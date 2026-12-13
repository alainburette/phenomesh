use super::{ExportKind, FigurePlan, Gpu, Synced};
use crate::app::render::SceneRenderer;
use std::time::{Duration, Instant};

pub const STALE_PREVIEW_TINT: egui::Color32 = egui::Color32::from_gray(110);

const PREVIEW_MAX_HEIGHT: f32 = 400.0;

#[derive(Clone, Debug, PartialEq)]
struct PreviewKey {
    plan: FigurePlan,
    scene: u64,
    size_px: [u32; 2],
}

pub struct FigurePreview {
    shown: Option<(PreviewKey, egui::TextureHandle)>,
    waiting: Option<(PreviewKey, Instant)>,
    pub settle: Duration,
}

impl Default for FigurePreview {
    fn default() -> Self {
        FigurePreview {
            shown: None,
            waiting: None,
            settle: Duration::from_millis(300),
        }
    }
}

impl FigurePreview {
    pub fn ui(&mut self, ui: &mut egui::Ui, state: &Synced, gpu: Option<Gpu<'_>>) {
        let width = ui.available_width();
        let ctx = ui.ctx().clone();
        let current = gpu.and_then(|(rs, scene)| self.refresh(&ctx, state, rs, scene, width));
        let unavailable = state.can_draw(ExportKind::Figure).map_or_else(
            |refusal| refusal.to_string(),
            |()| ExportKind::Figure.spec().failure.to_string(),
        );
        let Some((key, texture)) = &self.shown else {
            ui.small(unavailable);
            return;
        };
        let tint = if current.as_ref() == Some(key) {
            egui::Color32::WHITE
        } else {
            STALE_PREVIEW_TINT
        };
        let canvas = key.plan.canvas();
        let [w, h] = canvas;
        ui.add(egui::Image::new((texture.id(), preview_size(canvas, width))).tint(tint))
            .on_hover_text(format!("What Save figure panel writes, {w} × {h} px"));
        if current.is_none() {
            ui.small(unavailable);
        }
    }

    #[cfg(test)]
    pub fn texture(&self) -> Option<egui::TextureId> {
        self.shown.as_ref().map(|(_, texture)| texture.id())
    }

    fn refresh(
        &mut self,
        ctx: &egui::Context,
        state: &Synced,
        rs: &egui_wgpu::RenderState,
        scene: &mut SceneRenderer,
        width: f32,
    ) -> Option<PreviewKey> {
        let plan = state.plan(ExportKind::Figure)?;
        let canvas = plan.canvas();
        let shrink =
            (preview_size(canvas, width).x * ctx.pixels_per_point() / canvas[0] as f32).min(1.0);
        let key = PreviewKey {
            plan,
            scene: scene.version(),
            size_px: canvas.map(|v| ((v as f32 * shrink).round() as u32).max(1)),
        };
        if self.due(&key, Instant::now()) {
            let figure = key.plan.render(rs, scene)?.compose();
            self.show(ctx, key.clone(), &figure);
        } else if self.waiting.is_some() {
            ctx.request_repaint_after(self.settle);
        }
        Some(key)
    }

    fn due(&mut self, key: &PreviewKey, now: Instant) -> bool {
        match &self.shown {
            Some((shown, _)) if shown == key => {
                self.waiting = None;
                return false;
            }
            None => return true,
            Some(_) => {}
        }
        match &self.waiting {
            Some((waited, since)) if waited == key => now.duration_since(*since) >= self.settle,
            _ => {
                self.waiting = Some((key.clone(), now));
                self.settle.is_zero()
            }
        }
    }

    fn show(&mut self, ctx: &egui::Context, key: PreviewKey, figure: &image::RgbaImage) {
        let [w, h] = key.size_px;
        let small = image::imageops::thumbnail(figure, w, h);
        let image =
            egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], small.as_raw());
        let options = egui::TextureOptions::LINEAR;
        let texture = match self.shown.take() {
            Some((_, mut texture)) => {
                texture.set(image, options);
                texture
            }
            None => ctx.load_texture("figure_preview", image, options),
        };
        self.shown = Some((key, texture));
        self.waiting = None;
    }
}

fn preview_size(canvas: [u32; 2], width: f32) -> egui::Vec2 {
    let [w, h] = canvas.map(|v| v as f32);
    egui::vec2(w, h) * (width / w).min(PREVIEW_MAX_HEIGHT / h)
}
