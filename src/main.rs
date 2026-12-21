#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod export;
mod item;
mod loader;
// Merging shared boards is web-only for now; the desktop build keeps it for its tests.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod merge;
mod model;
mod pdf;
mod rich;
mod scene;
mod smooth;
mod task;
#[cfg(target_arch = "wasm32")]
mod web;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result {
    let startup_file = std::env::args_os().nth(1).map(std::path::PathBuf::from);

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("RifRef")
            .with_inner_size([1200.0, 800.0])
            .with_min_inner_size([200.0, 150.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native(
        "RifRef",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, startup_file)))),
    )
}

/// The web build: runs in the `the_canvas_id` canvas of index.html, drawn with WebGL.
#[cfg(target_arch = "wasm32")]
fn main() {
    use wasm_bindgen::JsCast as _;

    eframe::WebLogger::init(log::LevelFilter::Warn).ok();

    wasm_bindgen_futures::spawn_local(async {
        let document = web_sys::window()
            .and_then(|w| w.document())
            .expect("no document");
        let canvas = document
            .get_element_by_id("the_canvas_id")
            .expect("no canvas with id the_canvas_id")
            .dyn_into::<web_sys::HtmlCanvasElement>()
            .expect("the_canvas_id is not a canvas");

        let result = eframe::WebRunner::new()
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(|cc| Ok(Box::new(app::App::new(cc, None)))),
            )
            .await;

        if let Some(loading) = document.get_element_by_id("loading_text") {
            match result {
                Ok(()) => loading.remove(),
                Err(e) => {
                    loading.set_inner_html("<p>RifRef could not start. See the developer console for details.</p>");
                    panic!("failed to start eframe: {e:?}");
                }
            }
        }
    });
}
