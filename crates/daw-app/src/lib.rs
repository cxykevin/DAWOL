// SPDX-License-Identifier: AGPL-3.0-or-later

//! Browser entry point.
//!
//! M0 deliberately uses Canvas2D: it proves the wasm-bindgen/Canvas baseline
//! before the wgpu backend lands.  The production shell selects WebGL2/WebGPU
//! behind `daw_render::RenderBackend`.

#![forbid(unsafe_code)]

use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement};

/// Returns the crate version for the diagnostics page.
#[must_use]
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Starts the M0 canvas shell.
///
/// The canvas is sized in physical pixels from the window's CSS size and DPR.
/// A dark grid and a small status line are drawn until the real editor shell
/// is wired in.
#[wasm_bindgen]
pub fn start(canvas_id: &str) -> Result<(), JsValue> {
    console_error_panic_hook::set_once();

    let window = web_sys::window().ok_or_else(|| JsValue::from_str("window unavailable"))?;
    let document = window
        .document()
        .ok_or_else(|| JsValue::from_str("document unavailable"))?;
    let element = document
        .get_element_by_id(canvas_id)
        .ok_or_else(|| JsValue::from_str(&format!("canvas #{canvas_id} not found")))?;
    let canvas: HtmlCanvasElement = element.dyn_into()?;

    let dpr = window.device_pixel_ratio().clamp(1.0, 3.0);
    let width = window.inner_width()?.as_f64().unwrap_or(1280.0).max(1.0);
    let height = window.inner_height()?.as_f64().unwrap_or(720.0).max(1.0);
    canvas.set_width((width * dpr).round() as u32);
    canvas.set_height((height * dpr).round() as u32);
    canvas.set_attribute("style", &format!("width:{width}px;height:{height}px"))?;

    let context = canvas
        .get_context("2d")?
        .ok_or_else(|| JsValue::from_str("Canvas2D unavailable"))?;
    let context: CanvasRenderingContext2d = context.dyn_into()?;
    context.set_transform(dpr, 0.0, 0.0, dpr, 0.0, 0.0)?;

    context.set_fill_style_str("#111111");
    context.fill_rect(0.0, 0.0, width, height);

    context.set_stroke_style_str("#262626");
    context.set_line_width(1.0);
    for index in 0..48 {
        let x = index as f64 * 48.0;
        context.begin_path();
        context.move_to(x, 56.0);
        context.line_to(x, height);
        context.stroke();
    }
    for index in 0..24 {
        let y = 56.0 + index as f64 * 32.0;
        context.begin_path();
        context.move_to(0.0, y);
        context.line_to(width, y);
        context.stroke();
    }

    context.set_fill_style_str("#e07a5f");
    context.fill_rect(0.0, 0.0, width, 3.0);
    context.set_fill_style_str("#eeeeee");
    context.set_font("16px ui-sans-serif, system-ui, sans-serif");
    context.fill_text("DAWOL M0", 20.0, 34.0)?;
    context.set_fill_style_str("#9a9a9a");
    context.set_font("12px ui-monospace, monospace");
    context.fill_text(
        &format!("v{} · canvas2d baseline · wasm {}", version(), size_hint()),
        20.0,
        50.0,
    )?;

    Ok(())
}

fn size_hint() -> &'static str {
    if cfg!(target_arch = "wasm32") {
        "wasm32"
    } else {
        "native (preview)"
    }
}
