// Browser glue for the RifRef web build: file picking, downloads, clipboard images, the page
// title and unsaved-changes guard, and saving boards to Google Drive.
//
// Everything is exposed on `window.rifref`; the Rust side binds to it in src/web.rs.
//
// Google Drive uses the Google Identity Services token flow and the `drive.file` scope, which
// only lets RifRef see the files it created itself. No server is involved: the page talks to
// the Drive API directly with a short-lived access token.

(function () {
  "use strict";

  // ------------------------------------------------------------------ files

  /// Ask for files with a hidden <input type=file>. Resolves to [{name, data: Uint8Array}],
  /// or [] when the user cancels.
  function pickFiles(accept, multiple) {
    return new Promise((resolve, reject) => {
      const input = document.createElement("input");
      input.type = "file";
      input.accept = accept;
      input.multiple = multiple;
      input.style.display = "none";
      document.body.appendChild(input);
      const finish = () => input.remove();
      input.addEventListener("cancel", () => {
        finish();
        resolve([]);
      });
      input.addEventListener("change", async () => {
        try {
          const files = Array.from(input.files || []);
          const out = [];
          for (const f of files) {
            out.push({ name: f.name, data: new Uint8Array(await f.arrayBuffer()) });
          }
          resolve(out);
        } catch (e) {
          reject(e);
        } finally {
          finish();
        }
      });
      input.click();
    });
  }

  /// Save bytes as a download.
  function download(name, mime, data) {
    const blob = new Blob([new Uint8Array(data)], { type: mime });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = name;
    a.style.display = "none";
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
  }

  // -------------------------------------------------------------- clipboard

  // Images pasted (Ctrl+V) or read from the clipboard, waiting for the app to pick them up.
  let pasted = [];
  // Set by the app: asks it to repaint (and so to collect the pasted images).
  let waker = null;

  function setWaker(f) {
    waker = f;
  }

  function wake() {
    if (waker) waker();
  }

  async function queueImageFiles(files) {
    for (const f of files) {
      if (f.type.startsWith("image/")) {
        const ext = f.type.split("/")[1] || "png";
        pasted.push({ name: f.name || "pasted." + ext, data: new Uint8Array(await f.arrayBuffer()) });
      }
    }
    wake();
  }

  // Capture phase on window, so this runs before egui's own (text-only) paste handler.
  window.addEventListener(
    "paste",
    (e) => {
      const files = Array.from((e.clipboardData && e.clipboardData.files) || []);
      if (files.some((f) => f.type.startsWith("image/"))) {
        queueImageFiles(files);
      }
    },
    true
  );

  /// Images pasted since the last call, as [{name, data}], or null.
  function takePasted() {
    if (pasted.length === 0) return null;
    const out = pasted;
    pasted = [];
    return out;
  }

  /// Read images from the clipboard (the "Paste" menu item). They arrive through takePasted.
  /// Resolves to the number of images found.
  async function readClipboard() {
    if (!navigator.clipboard || !navigator.clipboard.read) {
      throw new Error("this browser can't read images from the clipboard here; press Ctrl+V instead");
    }
    const items = await navigator.clipboard.read();
    let n = 0;
    for (const item of items) {
      const type = item.types.find((t) => t.startsWith("image/"));
      if (type) {
        const blob = await item.getType(type);
        pasted.push({ name: "pasted." + type.split("/")[1], data: new Uint8Array(await blob.arrayBuffer()) });
        n++;
      }
    }
    wake();
    return n;
  }

  /// Put a PNG on the clipboard.
  async function copyPng(data) {
    if (!navigator.clipboard || !window.ClipboardItem) {
      throw new Error("this browser can't copy images");
    }
    const blob = new Blob([new Uint8Array(data)], { type: "image/png" });
    await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
  }

  // ------------------------------------------------- page title and leaving

  let dirty = false;

  function setDocState(title, isDirty) {
    if (document.title !== title) document.title = title;
    dirty = isDirty;
  }

  window.addEventListener("beforeunload", (e) => {
    if (dirty) {
      e.preventDefault();
      e.returnValue = "";
    }
  });

  // Browser shortcuts that clash with RifRef's (bookmark, search bar, find next, page info,
  // history, page zoom). eframe already keeps Ctrl+O/S/P. Ctrl+N/T/W belong to the browser and can't be taken.
  const TAKEN_KEYS = new Set(["d", "e", "g", "i", "y", "0", "=", "+", "-"]);
  window.addEventListener(
    "keydown",
    (e) => {
      if ((e.ctrlKey || e.metaKey) && !e.altKey && TAKEN_KEYS.has(e.key.toLowerCase())) {
        e.preventDefault();
      }
    },
    true
  );

  // ------------------------------------------------------------ Google Drive

  const SCOPE = "https://www.googleapis.com/auth/drive.file";
  const API = "https://www.googleapis.com/drive/v3";
  const UPLOAD = "https://www.googleapis.com/upload/drive/v3";
  const FOLDER_NAME = "RifRef";
  const FOLDER_MIME = "application/vnd.google-apps.folder";
  const BOARD_MIME = "application/json";
  const CLIENT_ID_KEY = "rifref.googleClientId";
  // Multipart uploads are meant for small files; bigger boards use a resumable upload.
  const MULTIPART_LIMIT = 5 * 1024 * 1024;

  let gisPromise = null;
  let tokenClient = null;
  let tokenClientId = null;
  let accessToken = null;
  let tokenExpiry = 0;
  let folderId = null;

  function clientId() {
    const meta = document.querySelector('meta[name="rifref-google-client-id"]');
    const fromPage = meta && meta.content.trim();
    // A placeholder left in by the build counts as unset.
    if (fromPage && !fromPage.startsWith("%")) return fromPage;
    try {
      return (localStorage.getItem(CLIENT_ID_KEY) || "").trim();
    } catch (_) {
      return "";
    }
  }

  function isConfigured() {
    return clientId() !== "";
  }

  /// Whether the client ID came from the page itself (so the app shouldn't offer to change it).
  function isBuiltIn() {
    const meta = document.querySelector('meta[name="rifref-google-client-id"]');
    const v = meta && meta.content.trim();
    return !!v && !v.startsWith("%");
  }

  function setClientId(id) {
    try {
      if (id) localStorage.setItem(CLIENT_ID_KEY, id.trim());
      else localStorage.removeItem(CLIENT_ID_KEY);
    } catch (_) {}
    tokenClient = null;
    accessToken = null;
    folderId = null;
    if (id) loadGis();
  }

  function loadGis() {
    if (!gisPromise) {
      gisPromise = new Promise((resolve, reject) => {
        const s = document.createElement("script");
        s.src = "https://accounts.google.com/gsi/client";
        s.async = true;
        s.onload = () => resolve();
        s.onerror = () => {
          gisPromise = null;
          reject(new Error("could not load Google sign-in (offline or blocked?)"));
        };
        document.head.appendChild(s);
      });
    }
    return gisPromise;
  }

  // Load the sign-in library early: the sign-in popup must open straight from a click, with no
  // network wait in between, or the browser blocks it.
  if (isConfigured()) loadGis().catch(() => {});

  function isSignedIn() {
    return accessToken !== null && Date.now() < tokenExpiry;
  }

  function requestToken() {
    const id = clientId();
    if (!id) return Promise.reject(new Error("Google Drive is not set up for this site"));
    if (!window.google || !google.accounts || !google.accounts.oauth2) {
      // Not loaded yet: load it, then the user has to click again (popups need a fresh click).
      return loadGis().then(() => {
        throw new Error("Google sign-in was still loading; please try again");
      });
    }
    return new Promise((resolve, reject) => {
      if (!tokenClient || tokenClientId !== id) {
        tokenClientId = id;
        tokenClient = google.accounts.oauth2.initTokenClient({
          client_id: id,
          scope: SCOPE,
          callback: () => {},
        });
      }
      tokenClient.callback = (resp) => {
        if (resp.error) {
          reject(new Error(resp.error_description || resp.error));
          return;
        }
        accessToken = resp.access_token;
        // Renew a minute early.
        tokenExpiry = Date.now() + (Number(resp.expires_in || 3600) - 60) * 1000;
        resolve(accessToken);
      };
      tokenClient.error_callback = (err) => {
        const why = err && err.type === "popup_closed" ? "sign-in was cancelled" :
          err && err.type === "popup_failed_to_open" ? "the sign-in popup was blocked" :
          (err && (err.message || err.type)) || "sign-in failed";
        reject(new Error(why));
      };
      tokenClient.requestAccessToken({ prompt: "" });
    });
  }

  function token() {
    return isSignedIn() ? Promise.resolve(accessToken) : requestToken();
  }

  async function errorText(r) {
    try {
      const j = await r.json();
      if (j.error && j.error.message) return `Google Drive: ${j.error.message} (${r.status})`;
    } catch (_) {}
    return `Google Drive: HTTP ${r.status}`;
  }

  /// An authorized Drive request; signs in again once if the token was rejected.
  async function api(method, url, opts) {
    opts = opts || {};
    for (let attempt = 0; ; attempt++) {
      const t = await token();
      const r = await fetch(url, {
        method,
        body: opts.body,
        headers: Object.assign({}, opts.headers, { Authorization: "Bearer " + t }),
      });
      if (r.status === 401 && attempt === 0) {
        accessToken = null;
        continue;
      }
      if (!r.ok) throw new Error(await errorText(r));
      return r;
    }
  }

  function q(s) {
    return "'" + s.replace(/\\/g, "\\\\").replace(/'/g, "\\'") + "'";
  }

  /// The "RifRef" folder boards are saved in, created on first use.
  async function folder() {
    if (folderId) return folderId;
    const query = `mimeType=${q(FOLDER_MIME)} and name=${q(FOLDER_NAME)} and trashed=false`;
    const r = await api("GET", `${API}/files?q=${encodeURIComponent(query)}&fields=files(id)&spaces=drive`);
    const found = (await r.json()).files || [];
    if (found.length > 0) {
      folderId = found[0].id;
    } else {
      const c = await api("POST", `${API}/files?fields=id`, {
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ name: FOLDER_NAME, mimeType: FOLDER_MIME }),
      });
      folderId = (await c.json()).id;
    }
    return folderId;
  }

  /// The boards RifRef saved, newest first, as a JSON string of [{id, name, modifiedTime, size}].
  async function list() {
    const query = "appProperties has { key='rifref' and value='board' } and trashed=false";
    const fields = "files(id,name,modifiedTime,size)";
    const r = await api(
      "GET",
      `${API}/files?q=${encodeURIComponent(query)}&fields=${fields}&orderBy=modifiedTime desc&pageSize=200&spaces=drive`
    );
    return JSON.stringify((await r.json()).files || []);
  }

  /// A board's bytes.
  async function load(id) {
    const r = await api("GET", `${API}/files/${encodeURIComponent(id)}?alt=media`);
    return new Uint8Array(await r.arrayBuffer());
  }

  function multipartBody(meta, data) {
    const boundary = "rifref" + Math.random().toString(36).slice(2);
    const head =
      `--${boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n` +
      JSON.stringify(meta) +
      `\r\n--${boundary}\r\nContent-Type: ${BOARD_MIME}\r\n\r\n`;
    const tail = `\r\n--${boundary}--`;
    return { body: new Blob([head, data, tail]), type: `multipart/related; boundary=${boundary}` };
  }

  /// Create (id null) or overwrite a board. Resolves to a JSON string {id, name}.
  async function save(id, name, bytes) {
    const data = new Uint8Array(bytes); // copy: the wasm memory view may move
    const meta = { name };
    if (!id) {
      meta.mimeType = BOARD_MIME;
      meta.parents = [await folder()];
      meta.appProperties = { rifref: "board" };
    }
    const path = id ? `/files/${encodeURIComponent(id)}` : "/files";
    const method = id ? "PATCH" : "POST";
    let r = null;
    if (data.length > MULTIPART_LIMIT) {
      const init = await api(method, `${UPLOAD}${path}?uploadType=resumable&fields=id,name`, {
        headers: { "Content-Type": "application/json; charset=UTF-8" },
        body: JSON.stringify(meta),
      });
      const session = init.headers.get("Location");
      if (session) {
        r = await fetch(session, { method: "PUT", body: data, headers: { "Content-Type": BOARD_MIME } });
        if (!r.ok) throw new Error(await errorText(r));
      }
    }
    if (!r) {
      const m = multipartBody(meta, data);
      r = await api(method, `${UPLOAD}${path}?uploadType=multipart&fields=id,name`, {
        headers: { "Content-Type": m.type },
        body: m.body,
      });
    }
    const f = await r.json();
    return JSON.stringify({ id: f.id, name: f.name });
  }

  function signOut() {
    if (accessToken && window.google && google.accounts && google.accounts.oauth2) {
      google.accounts.oauth2.revoke(accessToken, () => {});
    }
    accessToken = null;
    tokenExpiry = 0;
    folderId = null;
  }

  window.rifref = {
    setWaker,
    pickFiles,
    download,
    takePasted,
    readClipboard,
    copyPng,
    setDocState,
    drive: { isConfigured, isBuiltIn, setClientId, isSignedIn, list, load, save, signOut },
  };
})();
