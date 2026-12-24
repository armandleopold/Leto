//! What the window shows over pictures the graphics card shows itself, for
//! the card to draw it over them: see `front.rs` of `leto-media`.

use std::sync::Arc;

use egui::{
    Context, LayerId, Order, Rect, TextureId,
    epaint::{ClippedShape, Primitive},
};
use leto_media::{Corner, Glyphs, Mesh, Overlay};

use super::stream::{SIGNS, sign_layer};

/// What goes over the pictures, made again only when it changes.
#[derive(Default)]
pub struct Overlaid {
    /// What it was made from: the shapes, the place of the pictures and the
    /// scale of the window.
    from: Option<(Vec<ClippedShape>, Rect, f32)>,
    made: Option<Arc<Overlay>>,
    glyphs: Option<Arc<Glyphs>>,
}

impl Overlaid {
    /// Everything drawn in this frame over the screen of the stream, whose
    /// pictures are at `place`: the bar, the statistics, the signs, and what
    /// a button says when the pointer rests on it. The same one as before
    /// while nothing of it changes.
    pub fn of(&mut self, ctx: &Context, place: Rect) -> Option<&Arc<Overlay>> {
        let scale = ctx.pixels_per_point();
        let shapes = over(ctx);
        let same = self
            .from
            .as_ref()
            .is_some_and(|(was, at, by)| *at == place && *by == scale && *was == shapes);
        if !same {
            self.made = (!shapes.is_empty()).then(|| {
                let meshes = meshes(ctx, shapes.clone(), place, scale);
                Arc::new(Overlay { meshes, glyphs: self.glyphs(ctx) })
            });
            self.from = Some((shapes, place, scale));
        }
        self.made.as_ref()
    }

    /// The letters of the window's fonts, which grow as new ones are shown.
    fn glyphs(&mut self, ctx: &Context) -> Arc<Glyphs> {
        let image = ctx.fonts(|fonts| fonts.image());
        let pixels = image.pixels.iter().flat_map(|pixel| pixel.to_array()).collect();
        let now = Glyphs { size: image.size, pixels };
        match &self.glyphs {
            Some(had) if **had == now => had.clone(),
            _ => self.glyphs.insert(Arc::new(now)).clone(),
        }
    }
}

/// The shapes of this frame over the screen of the stream, from the bottom
/// to the top.
fn over(ctx: &Context) -> Vec<ClippedShape> {
    let mut layers: Vec<LayerId> = ctx.memory(|memory| {
        memory.layer_ids().filter(|layer| layer.order >= Order::Foreground).collect()
    });
    // Those are none of egui's areas, so none of them is there twice.
    layers.extend(SIGNS.map(sign_layer));
    // In each order, egui draws the layers it does not list last.
    layers.sort_by_key(|layer| layer.order);
    ctx.graphics(|graphics| {
        layers
            .iter()
            .filter_map(|layer| graphics.get(*layer))
            .flat_map(|list| list.all_entries().cloned())
            .filter(|entry| !matches!(entry.shape, egui::Shape::Noop))
            .collect()
    })
}

/// `shapes` as triangles in pixels of the pane, which is at `place`.
fn meshes(ctx: &Context, shapes: Vec<ClippedShape>, place: Rect, scale: f32) -> Vec<Mesh> {
    // The pane starts at a whole pixel, as `app.rs` places it.
    let start = (place.min.to_vec2() * scale).round();
    #[allow(clippy::cast_possible_truncation)]
    let pixel = |points: f32, start: f32| (points * scale - start).round() as i32;
    ctx.tessellate(shapes, scale)
        .into_iter()
        .filter_map(|clipped| {
            // Pictures and drawings of the card's own are none of what the
            // stream screen shows over its pictures.
            let Primitive::Mesh(mesh) = clipped.primitive else { return None };
            if mesh.texture_id != TextureId::default() || mesh.indices.is_empty() {
                return None;
            }
            let clip = clipped.clip_rect;
            Some(Mesh {
                within: [
                    pixel(clip.min.x, start.x).max(0),
                    pixel(clip.min.y, start.y).max(0),
                    pixel(clip.max.x, start.x).max(0),
                    pixel(clip.max.y, start.y).max(0),
                ],
                corners: mesh
                    .vertices
                    .iter()
                    .map(|vertex| Corner {
                        at: (vertex.pos.to_vec2() * scale - start).into(),
                        place: vertex.uv.into(),
                        colour: vertex.color.to_array(),
                    })
                    .collect(),
                triangles: mesh.indices,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use egui::{Area, Color32, Id, RawInput, pos2, vec2};

    use super::*;

    #[test]
    fn what_goes_over_the_pictures_is_made_once_and_again_when_it_changes() {
        let ctx = Context::default();
        let place = Rect::from_min_size(pos2(10.0, 20.0), vec2(300.0, 200.0));
        let mut overlaid = Overlaid::default();
        let mut time = 0.0;
        let mut frame = |text: Option<&str>| {
            // Whatever fades in has done so by the next frame.
            time += 1.0;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0))),
                time: Some(time),
                ..RawInput::default()
            };
            let mut made = None;
            let mut output = ctx.run_ui(input, |ui| {
                // Under the pictures: none of it goes over them.
                ui.painter().rect_filled(place, 0, Color32::RED);
                if let Some(text) = text {
                    Area::new(Id::unique("card"))
                        .order(Order::Foreground)
                        .fixed_pos(pos2(30.0, 50.0))
                        .show(ui.ctx(), |ui| {
                            egui::Frame::new()
                                .fill(Color32::from_black_alpha(128))
                                .inner_margin(20)
                                .show(ui, |ui| ui.label(text));
                        });
                    let sign = ui.ctx().layer_painter(sign_layer(SIGNS[0]));
                    sign.circle_filled(pos2(100.0, 100.0), 5.0, Color32::GREEN);
                }
                made = overlaid.of(ui.ctx(), place).cloned();
            });
            output.textures_delta.clear();
            made
        };
        assert_eq!(frame(None), None, "nothing over the pictures");
        // An area takes a frame to know its size, and one to fade in.
        frame(Some("One"));
        frame(Some("One"));
        let first = frame(Some("One")).expect("the card");
        let again = frame(Some("One")).expect("the card");
        assert!(Arc::ptr_eq(&first, &again), "the same while nothing changes");
        let other = frame(Some("Two")).expect("the card");
        assert_ne!(first, other);

        let corners: Vec<_> = first.meshes.iter().flat_map(|mesh| &mesh.corners).collect();
        // The ground of the card, see-through and in pixels of the pane.
        let ground: Vec<_> =
            corners.iter().filter(|corner| corner.colour == [0, 0, 0, 128]).collect();
        assert!(!ground.is_empty());
        let left = ground.iter().map(|corner| corner.at[0]).fold(f32::MAX, f32::min);
        let top = ground.iter().map(|corner| corner.at[1]).fold(f32::MAX, f32::min);
        assert!((left - 20.0).abs() <= 1.0 && (top - 30.0).abs() <= 1.0, "{left}, {top}");
        assert!(corners.iter().any(|corner| corner.colour == [0, 255, 0, 255]), "the sign");
        assert!(!corners.iter().any(|corner| corner.colour == [255, 0, 0, 255]), "the pictures");
        for mesh in &first.meshes {
            assert!(mesh.triangles.iter().all(|&at| (at as usize) < mesh.corners.len()));
        }
        assert_eq!(first.glyphs.pixels.len(), first.glyphs.size[0] * first.glyphs.size[1] * 4);
        assert_eq!(frame(None), None, "gone again");
    }
}
