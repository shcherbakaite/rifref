//! Context UI, in the manner of CAD programs: what you can do with the selection sits next to it.
//!
//! * The **context toolbar** floats just above the selection with its most used actions.
//! * The **properties panel** on the right holds everything else for the selection, in
//!   sections for what is selected (image, text, 3D model, file, link) and for arranging it.
//!
//! The right-click menu keeps only what concerns the board itself.

use super::*;

/// What the selection is made of, for the panel's title and sections.
#[derive(Default)]
pub(super) struct SelKinds {
    pub images: usize,
    pub texts: usize,
    pub models: usize,
    pub files: usize,
    pub strokes: usize,
    pub links: usize,
}

impl SelKinds {
    fn items(&self) -> usize {
        self.images + self.texts + self.models + self.files + self.strokes
    }

    fn title(&self) -> String {
        let one = |n: usize, s: &str, p: &str| format!("{n} {}", if n == 1 { s } else { p });
        let kinds = [
            (self.images, "image", "images"),
            (self.texts, "text", "texts"),
            (self.models, "3D model", "3D models"),
            (self.files, "file", "files"),
            (self.strokes, "stroke", "strokes"),
            (self.links, "link", "links"),
        ];
        let present: Vec<_> = kinds.iter().filter(|k| k.0 > 0).collect();
        match present.as_slice() {
            [] => "Nothing selected".into(),
            [(1, s, _)] => {
                let mut s = s.to_string();
                s[..1].make_ascii_uppercase();
                s
            }
            [(n, s, p)] => one(*n, s, p),
            _ => one(self.items() + self.links, "item", "items"),
        }
    }
}

/// Width of the properties panel.
const PANEL_W: f32 = 230.0;

impl App {
    pub(super) fn sel_kinds(&self) -> SelKinds {
        let mut k = SelKinds::default();
        for it in self.selected() {
            match &it.content {
                Content::Image(_) => k.images += 1,
                Content::Text(_) => k.texts += 1,
                Content::Model(_) => k.models += 1,
                Content::File(_) => k.files += 1,
                Content::Stroke(_) => k.strokes += 1,
            }
        }
        k.links = self.links.iter().filter(|l| l.selected).count();
        k
    }

    /// The context UI shows when something is selected and nothing else is going on.
    fn context_ui_shown(&self) -> bool {
        self.show_toolbar
            && !self.export_mode
            && self.title_edit.is_none()
            && self.textbox_edit.is_none()
            && (self.any_selected() || self.any_link_selected())
    }

    /// The selection's outline on screen (items, or the selected links' pins).
    fn selection_screen_rect(&self) -> Option<Rect> {
        if let Some(f) = self.selection_frame() {
            let c = f.corners().map(|c| self.w2s(c));
            return Some(Rect::from_points(&c));
        }
        let pts: Vec<Pos2> = self
            .link_lines()
            .into_iter()
            .filter(|(i, ..)| self.links[*i].selected)
            .flat_map(|(_, a, b)| [self.w2s(a), self.w2s(b)])
            .collect();
        (!pts.is_empty()).then(|| Rect::from_points(&pts))
    }

    // ------------------------------------------------------------ context toolbar

    /// The small toolbar floating above the selection. It stays out of the way while the
    /// selection is being dragged, and while the view moves.
    pub(super) fn context_toolbar(&mut self, ctx: &egui::Context) {
        if !self.context_ui_shown() || !matches!(self.drag, Drag::None) || self.flight.is_some() {
            return;
        }
        let Some(sel) = self.selection_screen_rect() else {
            return;
        };
        let view = self.canvas_rect;
        if !view.intersects(sel) {
            return;
        }
        let id = Id::new("context-toolbar");
        // Its size from the last frame places it centred above the selection, or below it
        // when there is no room above; it always stays on screen.
        let size = ctx.memory(|m| m.area_rect(id)).map_or(vec2(300.0, 32.0), |r| r.size());
        let gap = 10.0;
        let top_limit = view.top() + 56.0; // under the main toolbar
        let mut y = sel.top() - gap - size.y;
        if y < top_limit {
            y = sel.bottom() + gap;
        }
        if y + size.y > view.bottom() - 30.0 {
            y = top_limit.max(sel.top() + gap); // inside the selection, near its top
        }
        let x = (sel.center().x - size.x * 0.5).clamp(view.left() + 6.0, (view.right() - size.x - PANEL_W - 20.0).max(view.left() + 6.0));
        let k = self.sel_kinds();
        egui::Area::new(id)
            .fixed_pos(pos2(x, y))
            .order(Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).inner_margin(egui::Margin::symmetric(6, 4)).show(ui, |ui| {
                    ui.horizontal(|ui| self.context_toolbar_buttons(ui, ctx, &k));
                });
            });
    }

    fn context_toolbar_buttons(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, k: &SelKinds) {
        let only = |n: usize| n == k.items() && k.links == 0;
        // What is particular to the selection first.
        if self.cropping.is_some() {
            if tool_button(ui, "Done", "Finish cropping (Enter)") {
                self.finish_crop();
            }
            if tool_button(ui, "Reset crop", "Show the whole image again") {
                self.reset_crop();
            }
            return;
        }
        if let Some(i) = self.single_selected_text() {
            if tool_button(ui, "Edit", "Edit the text (Enter or double-click)") {
                self.start_text_edit(i);
            }
            let current = match &self.items[i].content {
                Content::Text(t) => t.bg,
                _ => None,
            };
            for c in NOTE_COLORS.iter().take(4) {
                if swatch(ui, *c, current == Some(*c)).on_hover_text("Background").clicked() {
                    self.set_text_bg(Some(*c));
                }
            }
            if current.is_some() && tool_button(ui, "No bg", "Take the background away") {
                self.set_text_bg(None);
            }
            ui.separator();
        }
        if self.single_selected_image().is_some() && only(1) {
            if tool_button(ui, "Crop", "Crop the image (C)") {
                self.start_crop(ctx);
            }
        }
        if let Some(f) = self.single_selected_file() {
            let label = if k.models == 1 { "Open STL" } else { "Open" };
            if tool_button(ui, label, &format!("{} · {}", f.name, format_bytes(f.bytes.len()))) {
                self.open_attachment(ctx, &f);
            }
        }
        if k.models > 0 {
            ui.menu_button("3D view…", |ui| self.model_view_menu(ui));
        }
        if self.single_selected_card().is_some() && tool_button(ui, "Title", "Give it a title (T)") {
            self.title_selected(ctx);
        }
        if k.links == 1 && k.items() == 0 {
            if let Some(l) = self.links.iter().position(|l| l.selected) {
                if tool_button(ui, "Go to start", "Jump to the item the link starts at") {
                    self.follow_link(l, true);
                }
                if tool_button(ui, "Go to end", "Jump to the item the link points at") {
                    self.follow_link(l, false);
                }
            }
        }
        if k.links > 0 && tool_button(ui, "Reverse", "Reverse the link direction") {
            self.reverse_links();
        }
        if k.items() > 1 && tool_button(ui, "Group", "Group the selection (Ctrl+G)") {
            self.group_selected(ctx);
        }
        if k.items() > 0 {
            ui.separator();
            if tool_button(ui, "↺", "Rotate 90° left (Shift+R)") {
                self.rotate_quarter(false);
            }
            if tool_button(ui, "↻", "Rotate 90° right (R)") {
                self.rotate_quarter(true);
            }
            if tool_button(ui, "Front", "Bring to front (PgUp)") {
                self.reorder(true);
            }
            if tool_button(ui, "Duplicate", "Duplicate (Ctrl+D)") {
                self.duplicate();
            }
        }
        if tool_button(ui, "Delete", "Delete (Del)") {
            self.delete_selected();
        }
    }

    // ------------------------------------------------------------ properties panel

    /// Everything that can be done with the selection, docked on the right. It floats over the
    /// board, so the view doesn't shift when it opens.
    pub(super) fn properties_panel(&mut self, ctx: &egui::Context) {
        if !self.show_properties || !self.context_ui_shown() {
            return;
        }
        let k = self.sel_kinds();
        let top = 56.0; // under the main toolbar
        egui::Area::new(Id::new("properties"))
            .anchor(Align2::RIGHT_TOP, vec2(-10.0, top))
            .order(Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(PANEL_W);
                    ui.horizontal(|ui| {
                        ui.strong(k.title());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("×").on_hover_text("Hide this panel (View → Properties panel)").clicked() {
                                self.show_properties = false;
                            }
                        });
                    });
                    ui.separator();
                    let max_h = (self.canvas_rect.height() - top - 110.0).max(120.0);
                    // An area lays its content out in last frame's size: give the sections the
                    // room they may take, or the panel could never grow (it shrinks to fit).
                    ui.allocate_ui(vec2(PANEL_W, max_h), |ui| {
                        egui::ScrollArea::vertical().max_height(max_h).show(ui, |ui| {
                            self.properties_sections(ui, ctx, &k);
                        });
                    });
                });
            });
    }

    fn properties_sections(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, k: &SelKinds) {
        if k.texts > 0 {
            section(ui, "Text", |ui| self.text_section(ui, ctx));
        }
        if k.images > 0 || k.files > 0 || k.models > 0 || k.texts > 0 {
            section(ui, "Card", |ui| self.card_section(ui, ctx, k));
        }
        if k.models > 0 {
            section(ui, "3D view", |ui| self.model_section(ui));
        }
        if k.strokes > 0 || k.links > 0 {
            section(ui, if k.links > 0 && k.strokes == 0 { "Link" } else { "Ink" }, |ui| self.ink_section(ui, k));
        }
        if k.items() > 0 {
            section(ui, "Transform", |ui| self.transform_section(ui, k));
            section(ui, "Arrange", |ui| self.arrange_section(ui, ctx, k));
        }
        section(ui, "Edit", |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Copy").on_hover_text("Ctrl+C").clicked() {
                    self.copy(ctx);
                }
                if k.items() > 0 && ui.button("Duplicate").on_hover_text("Ctrl+D").clicked() {
                    self.duplicate();
                }
                if ui.button("Delete").on_hover_text("Del").clicked() {
                    self.delete_selected();
                }
            });
        });
    }

    fn text_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(t) = self.selected().find_map(|it| match &it.content {
            Content::Text(t) => Some(t.clone()),
            _ => None,
        }) else {
            return;
        };
        if let Some(i) = self.single_selected_text() {
            if ui.button("Edit text").on_hover_text("Enter or double-click").clicked() {
                self.start_text_edit(i);
            }
        }
        ui.horizontal(|ui| {
            ui.label("Size");
            let at = TEXT_SIZES.iter().position(|&s| s >= t.size).unwrap_or(TEXT_SIZES.len() - 1);
            if ui.small_button("A−").on_hover_text("Smaller text (it rewraps)").clicked() {
                let s = TEXT_SIZES[at.saturating_sub(1)];
                self.restyle_texts(ctx, |t| t.size = s);
            }
            ui.label(format!("{:.0}", t.size));
            if ui.small_button("A+").on_hover_text("Bigger text (it rewraps)").clicked() {
                let s = TEXT_SIZES[(at + 1).min(TEXT_SIZES.len() - 1)];
                self.restyle_texts(ctx, |t| t.size = s);
            }
        });
        ui.label(egui::RichText::new("Colour").small().weak());
        ui.horizontal_wrapped(|ui| {
            for c in INK_COLORS {
                if swatch(ui, c, c == t.color).on_hover_text("Text colour").clicked() {
                    self.restyle_texts(ctx, |t| t.color = c);
                }
            }
        });
        ui.label(egui::RichText::new("Background").small().weak());
        ui.horizontal_wrapped(|ui| {
            if ui.selectable_label(t.bg.is_none(), "None").clicked() {
                self.set_text_bg(None);
            }
            for c in NOTE_COLORS {
                if swatch(ui, c, t.bg == Some(c)).clicked() {
                    self.set_text_bg(Some(c));
                }
            }
        });
        let mut wrapped = t.wrap.is_some();
        if ui
            .checkbox(&mut wrapped, "Wrap")
            .on_hover_text("Wrap at the box's width; while editing, drag its right edge to change it")
            .clicked()
        {
            self.set_text_wrap(ctx, wrapped);
        }
    }

    fn card_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, k: &SelKinds) {
        if self.cropping.is_some() {
            ui.horizontal(|ui| {
                if ui.button("Finish crop").on_hover_text("Enter").clicked() {
                    self.finish_crop();
                }
                if ui.button("Reset crop").clicked() {
                    self.reset_crop();
                }
            });
        } else if self.single_selected_image().is_some() {
            ui.horizontal(|ui| {
                if ui.button("Crop").on_hover_text("C").clicked() {
                    self.start_crop(ctx);
                }
                if ui.button("Reset crop").clicked() {
                    self.reset_crop();
                }
            });
        }
        if let Some(i) = self.single_selected_card() {
            let title = self.items[i].title.clone();
            ui.horizontal(|ui| {
                ui.label("Title");
                let shown = if title.is_empty() { "none".to_string() } else { title };
                if ui.button(shown).on_hover_text("Click to edit the title (T)").clicked() {
                    self.title_selected(ctx);
                }
            });
        }
        ui.label(egui::RichText::new("Label colour").small().weak());
        ui.horizontal_wrapped(|ui| {
            let none = self.selected().filter(|it| !it.is_stroke()).all(|it| it.tag.is_none());
            if ui.selectable_label(none, "None").clicked() {
                self.set_tag(None);
            }
            for c in TAG_COLORS {
                let on = self.selected().filter(|it| !it.is_stroke()).all(|it| it.tag == Some(c));
                if swatch(ui, c, on).clicked() {
                    self.set_tag(Some(c));
                }
            }
        });
        if let Some(f) = self.single_selected_file() {
            ui.weak(format!("{} · {}", f.name, format_bytes(f.bytes.len())));
            ui.horizontal(|ui| {
                let label = if k.models == 1 { "Open STL" } else { "Open" };
                if ui.button(label).on_hover_text("Enter").clicked() {
                    self.open_attachment(ctx, &f);
                }
                if ui.button("Save as…").clicked() {
                    self.save_attachment(ctx, &f);
                }
            });
        }
        match self.single_selected_picture() {
            Some(Ok(p)) => {
                if ui
                    .button("Save picture as…")
                    .on_hover_text(format!("The original file · {}", format_bytes(p.bytes.len())))
                    .clicked()
                {
                    self.save_attachment(ctx, &p);
                }
            }
            Some(Err(())) => {
                ui.add_enabled(false, egui::Button::new("Save picture as… (loading)"));
            }
            None => {}
        }
    }

    fn model_section(&mut self, ui: &mut egui::Ui) {
        let Some(cur) = self.selected().find_map(|it| match &it.content {
            Content::Model(m) => Some(m.view),
            _ => None,
        }) else {
            return;
        };
        ui.label(egui::RichText::new("Standard views").small().weak());
        ui.horizontal_wrapped(|ui| {
            for (name, yaw, pitch) in model::STANDARD_VIEWS {
                if ui.small_button(name).clicked() {
                    self.change_model_views(|v| v.set_standard(yaw, pitch));
                }
            }
            if ui.small_button("Reset").on_hover_text("Back to how it first showed").clicked() {
                self.reset_model_views();
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (p, label, _) in model::Projection::ALL {
                if ui
                    .selectable_label(cur.look.projection == p, label)
                    .on_hover_text(if p == model::Projection::Orthographic {
                        "No perspective: parallel edges stay parallel, as in a drawing"
                    } else {
                        "Further away looks smaller, as a camera sees it"
                    })
                    .clicked()
                {
                    self.change_model_views(|v| v.look.projection = p);
                }
            }
        });
        ui.weak("Alt+drag turns it, Alt+scroll zooms.");
        ui.label(egui::RichText::new("Display").small().weak());
        ui.horizontal_wrapped(|ui| {
            for (d, label, _) in model::Display::ALL {
                if ui.selectable_label(cur.look.display == d, label).clicked() {
                    self.change_model_views(|v| v.look.display = d);
                }
            }
        });
        ui.label(egui::RichText::new("Lighting").small().weak());
        ui.horizontal_wrapped(|ui| {
            for (l, label, _) in model::Lighting::ALL {
                if ui.selectable_label(cur.look.lighting == l, label).clicked() {
                    self.change_model_views(|v| v.look.lighting = l);
                }
            }
        });
        ui.label(egui::RichText::new("Colour").small().weak());
        ui.horizontal_wrapped(|ui| {
            for (m, label, _) in model::Material::ALL {
                if ui.selectable_label(cur.look.material == m, label).clicked() {
                    self.change_model_views(|v| v.look.material = m);
                }
            }
        });
    }

    fn ink_section(&mut self, ui: &mut egui::Ui, k: &SelKinds) {
        ui.horizontal_wrapped(|ui| {
            for c in INK_COLORS {
                let on = self.selected().all(|it| !matches!(&it.content, Content::Stroke(s) if s.color != c))
                    && self.links.iter().filter(|l| l.selected).all(|l| l.color == c);
                if swatch(ui, c, on).on_hover_text("Colour").clicked() {
                    self.pen_color = c;
                    self.recolor_ink(c);
                }
            }
        });
        if k.links > 0 {
            ui.horizontal(|ui| {
                if ui.button("Reverse direction").clicked() {
                    self.reverse_links();
                }
                let mut arrow = self.links.iter().filter(|l| l.selected).all(|l| l.arrow);
                if ui.checkbox(&mut arrow, "Arrowhead").clicked() {
                    self.set_link_arrows(arrow);
                }
            });
            if k.links == 1 {
                if let Some(l) = self.links.iter().position(|l| l.selected) {
                    ui.horizontal(|ui| {
                        if ui.button("Go to start").clicked() {
                            self.follow_link(l, true);
                        }
                        if ui.button("Go to end").clicked() {
                            self.follow_link(l, false);
                        }
                    });
                }
            }
        }
    }

    fn transform_section(&mut self, ui: &mut egui::Ui, k: &SelKinds) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("↺ 90°").on_hover_text("Rotate left (Shift+R)").clicked() {
                self.rotate_quarter(false);
            }
            if ui.button("↻ 90°").on_hover_text("Rotate right (R)").clicked() {
                self.rotate_quarter(true);
            }
            if ui.button("Flip ↔").on_hover_text("Flip horizontal (H)").clicked() {
                self.flip(true);
            }
            if ui.button("Flip ↕").on_hover_text("Flip vertical (Shift+H)").clicked() {
                self.flip(false);
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui.button("Reset").on_hover_text("Reset rotation, flips and scale (Ctrl+T)").clicked() {
                self.reset_transform();
            }
            if k.items() > 1 && ui.button("Same size").on_hover_text("Normalize sizes").clicked() {
                self.normalize();
            }
        });
    }

    fn arrange_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, k: &SelKinds) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("To front").on_hover_text("PgUp").clicked() {
                self.reorder(true);
            }
            if ui.button("To back").on_hover_text("PgDn").clicked() {
                self.reorder(false);
            }
        });
        let grouped = self.selected().any(|it| it.group.is_some());
        ui.horizontal_wrapped(|ui| {
            if k.items() > 1 && ui.button("Group").on_hover_text("Ctrl+G").clicked() {
                self.group_selected(ctx);
            }
            if grouped {
                if ui.button("Ungroup").on_hover_text("Ctrl+Shift+G").clicked() {
                    self.ungroup_selected();
                }
                if ui.button("Leave group").on_hover_text("Take the selection out of its group").clicked() {
                    self.leave_groups();
                }
                if ui.button("Fit border").on_hover_text("Fit the group's border to its items").clicked() {
                    self.fit_group_borders();
                }
            }
        });
    }

    /// Change the size or colour of the selected texts (one undo step); their boxes refit.
    fn restyle_texts(&mut self, ctx: &egui::Context, change: impl Fn(&mut TextData)) {
        let changes = |it: &Item| {
            it.selected
                && matches!(&it.content, Content::Text(t) if {
                    let mut n = t.clone();
                    change(&mut n);
                    n.size != t.size || n.color != t.color
                })
        };
        if !self.items.iter().any(changes) {
            return;
        }
        self.push_undo();
        for it in self.items.iter_mut().filter(|it| it.selected) {
            if let Content::Text(t) = &mut it.content {
                change(t);
                fit_text_box(ctx, it);
            }
        }
    }

    /// Turn wrapping of the selected texts on (at their current width) or off.
    fn set_text_wrap(&mut self, ctx: &egui::Context, on: bool) {
        self.push_undo();
        for it in self.items.iter_mut().filter(|it| it.selected) {
            if let Content::Text(t) = &mut it.content {
                t.wrap = if on {
                    Some(t.wrap.unwrap_or((it.size.x - t.pad() * 2.0).max(t.size * 2.0)))
                } else {
                    None
                };
                fit_text_box(ctx, it);
            }
        }
    }
}

/// A compact button for the context toolbar; true when clicked.
fn tool_button(ui: &mut egui::Ui, label: &str, tip: &str) -> bool {
    ui.add(egui::Button::new(label).small()).on_hover_text(tip).clicked()
}

/// A section of the properties panel, open by default.
fn section(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::CollapsingHeader::new(egui::RichText::new(title).strong())
        .default_open(true)
        .show(ui, body);
    ui.add_space(2.0);
}
