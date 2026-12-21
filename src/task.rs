//! Background work that runs on threads on the desktop and cooperatively on the web.
//!
//! The browser build has no threads, so the same jobs run one at a time on the page's own
//! thread, handing control back to the browser between jobs so the board keeps repainting.

/// A unit of work for [`run_jobs`].
pub type Job<T> = Box<dyn FnOnce() -> T + Send>;

/// Run `f` off the UI: on its own thread on the desktop, as a task on the web.
#[cfg(not(target_arch = "wasm32"))]
pub fn spawn(f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(f);
}

#[cfg(target_arch = "wasm32")]
pub fn spawn(f: impl FnOnce() + 'static) {
    wasm_bindgen_futures::spawn_local(async move {
        // Let the frame that started the work finish first ("loading…" shows up).
        yield_now().await;
        f();
    });
}

/// Run `jobs` (in parallel on the desktop, one after another on the web), then pass their
/// results, in order, to `done`.
#[cfg(not(target_arch = "wasm32"))]
pub fn run_jobs<T: Send + 'static>(
    jobs: Vec<Job<T>>,
    panicked: impl Fn() -> T + Send + 'static,
    done: impl FnOnce(Vec<T>) + Send + 'static,
) {
    std::thread::spawn(move || done(run_jobs_now(jobs, panicked)));
}

/// Run `jobs` in parallel on scoped threads and return their results in order.
#[cfg(not(target_arch = "wasm32"))]
pub fn run_jobs_now<T: Send>(
    jobs: Vec<Box<dyn FnOnce() -> T + Send + '_>>,
    panicked: impl Fn() -> T,
) -> Vec<T> {
    std::thread::scope(|s| {
        let handles: Vec<_> = jobs.into_iter().map(|job| s.spawn(job)).collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|_| panicked()))
            .collect()
    })
}

#[cfg(target_arch = "wasm32")]
pub fn run_jobs<T: 'static>(
    jobs: Vec<Job<T>>,
    _panicked: impl Fn() -> T + 'static,
    done: impl FnOnce(Vec<T>) + 'static,
) {
    wasm_bindgen_futures::spawn_local(async move {
        let mut results = Vec::with_capacity(jobs.len());
        for job in jobs {
            yield_now().await;
            results.push(job());
        }
        done(results);
    });
}

/// Hand control back to the browser (a zero-delay timeout), so it can paint and handle input.
#[cfg(target_arch = "wasm32")]
pub async fn yield_now() {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        if let Some(w) = web_sys::window() {
            let _ = w.set_timeout_with_callback(&resolve);
        }
    });
    let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
}
