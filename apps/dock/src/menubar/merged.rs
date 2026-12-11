//! The notch grown into its popup: one shape from the screen edge down, in
//! the colour of what is playing.

use anyhow::Result;
use muelle_shell::icons::IconImage;
use windows::{
    Foundation::TimeSpan,
    UI::{
        Color,
        Composition::{
            CompositionEasingFunction, CompositionRoundedRectangleGeometry, ContainerVisual,
            VisualCollection,
        },
    },
    core::{Interface, h},
};
use windows_numerics::{Vector2, Vector3};

use crate::gfx::Gfx;

use super::{
    Look, Span,
    island::{IslandGeometry, island_shadow},
    paint::{add_visual, rgba},
};

/// The curved shoulder at each side of the notch, which content stays out of.
const SHOULDER: f32 = 12.0;
/// The colour without artwork, and under the AI usage.
const NAVY: [f32; 3] = [13.0, 27.0, 52.0];

/// As wide as the island or what the popup needs, whichever is more, centred
/// on the island and kept on the screen.
pub(super) fn merged_span(island: Span, content: f32, width: f32, scale: f32) -> Span {
    let wide = (content.max(island.width()) + 2.0 * (SHOULDER * scale).round()).min(width);
    let left = ((island.left + island.right - wide) / 2.0)
        .clamp(0.0, width - wide)
        .round();
    Span {
        left,
        right: left + wide.round(),
    }
}

/// The part of the grown notch between its shoulders.
pub(super) fn content_span(merged: Span, scale: f32) -> Span {
    let shoulder = (SHOULDER * scale).round();
    Span {
        left: merged.left + shoulder,
        right: merged.right - shoulder,
    }
}

/// The artwork's predominant colour: its pixels averaged, the vivid ones
/// counting far more than the greys.
fn predominant(image: &IconImage) -> Option<[f32; 3]> {
    let mut sum = [0.0_f32; 3];
    let mut total = 0.0;
    for pixel in image.bgra.as_chunks::<4>().0 {
        if pixel[3] < 200 {
            continue;
        }
        let [blue, green, red] = [pixel[0], pixel[1], pixel[2]].map(f32::from);
        let spread = (red.max(green).max(blue) - red.min(green).min(blue)) / 255.0;
        let weight = 0.02 + spread * spread * spread;
        for (channel, value) in sum.iter_mut().zip([red, green, blue]) {
            *channel += value * weight;
        }
        total += weight;
    }
    (total > 0.0).then(|| sum.map(|channel| channel / total))
}

/// The popup's colour: the artwork's, dark enough for light text, or pale
/// enough for dark text in the light theme.
pub(super) fn tint_of(artwork: Option<&IconImage>, light: bool) -> [u8; 3] {
    let colour = artwork.and_then(predominant);
    let mixed = match (colour, light) {
        (None, false) => NAVY,
        (None, true) => [244.0, 247.0, 252.0],
        (Some(colour), true) => colour.map(|channel| 255.0 - (255.0 - channel) * 0.18),
        (Some(colour), false) => {
            let brightest = colour.into_iter().fold(1.0_f32, f32::max);
            let scale = (78.0 / brightest).min(1.0);
            colour.map(|channel| channel * scale)
        }
    };
    mixed.map(|channel| channel.clamp(0.0, 255.0) as u8)
}

fn opaque([red, green, blue]: [u8; 3]) -> Color {
    rgba(red, green, blue, 250)
}

/// Draws the grown notch and returns the layer under the row of figures,
/// `bar_height` down and between the shoulders, for the popup's content.
pub(super) fn merged_surface(
    gfx: &Gfx,
    look: &Look,
    layers: &VisualCollection,
    span: Span,
    bar_height: f32,
    height: f32,
    tint: [u8; 3],
) -> Result<(VisualCollection, ContainerVisual, MergedClip)> {
    let c = &gfx.compositor;
    let geometry = IslandGeometry::new(span, 0.0, look);
    let (width, total) = (geometry.width, bar_height + height);
    let group = c.CreateContainerVisual()?;
    group.SetSize(Vector2::new(width, total))?;
    group.SetOffset(Vector3::new(span.left.round(), 0.0, 0.0))?;
    let content = group.Children()?;
    let line = geometry.scale.round().max(1.0);
    let outline = gfx.island_mask(width, total, geometry.scale)?;
    if look.widgets.island_shadow {
        content.InsertAtTop(&island_shadow(
            c,
            &outline.cast()?,
            Vector2::new(width, total),
            geometry,
        )?)?;
    }
    // A hairline edge: a paler silhouette with the fill just inside it.
    let edge = tint.map(|channel| {
        if look.light {
            channel.saturating_sub(28)
        } else {
            channel.saturating_add(28)
        }
    });
    for (colour, inset) in [(edge, 0.0), (tint, line)] {
        let size = Vector2::new(width - 2.0 * inset, total - inset);
        let masked = c.CreateMaskBrush()?;
        masked.SetSource(&c.CreateColorBrushWithColor(opaque(colour))?)?;
        masked.SetMask(&gfx.island_mask(size.X, size.Y, geometry.scale)?)?;
        add_visual(c, &content, &masked.cast()?, inset, 0.0, size.X, size.Y)?;
    }
    let inner = content_span(span, geometry.scale);
    let body = c.CreateContainerVisual()?;
    body.SetSize(Vector2::new(inner.width(), height))?;
    body.SetOffset(Vector3::new(inner.left - span.left, bar_height, 0.0))?;
    content.InsertAtTop(&body)?;
    layers.InsertAtTop(&group)?;
    // The popup opens by uncovering this shape from the island's own size.
    let shape = c.CreateRoundedRectangleGeometry()?;
    group.SetClip(&c.CreateGeometricClipWithGeometry(&shape)?)?;
    let px = |v| geometry.px(v);
    let margin = if look.widgets.island_shadow {
        px(24.0)
    } else {
        0.0
    };
    let clip = MergedClip {
        shape,
        left: span.left.round(),
        radius: px(22.0) + margin,
        open: Reveal {
            left: span.left.round() - margin,
            width: width + 2.0 * margin,
            height: total + margin,
        },
    };
    clip.set(clip.open)?;
    Ok((body.Children()?, group, clip))
}

/// The part of the grown notch in view, from the screen edge down.
#[derive(Clone, Copy)]
pub(super) struct Reveal {
    pub(super) left: f32,
    pub(super) width: f32,
    pub(super) height: f32,
}

impl Reveal {
    /// `share` of the way from this one to `other`.
    pub(super) fn towards(self, other: Reveal, share: f32) -> Reveal {
        let mix = |from: f32, to: f32| from + (to - from) * share;
        Reveal {
            left: mix(self.left, other.left),
            width: mix(self.width, other.width),
            height: mix(self.height, other.height),
        }
    }
}

pub(super) struct MergedClip {
    shape: CompositionRoundedRectangleGeometry,
    /// The shape's own left edge, which reveals are measured from.
    left: f32,
    radius: f32,
    pub(super) open: Reveal,
}

impl MergedClip {
    /// The rounded top corners stay above the screen edge.
    fn rect(&self, reveal: Reveal) -> (Vector2, Vector2) {
        (
            Vector2::new(reveal.left - self.left, -self.radius),
            Vector2::new(reveal.width, reveal.height + self.radius),
        )
    }

    fn set(&self, reveal: Reveal) -> Result<()> {
        let (offset, size) = self.rect(reveal);
        self.shape
            .SetCornerRadius(Vector2::new(self.radius, self.radius))?;
        self.shape.SetOffset(offset)?;
        self.shape.SetSize(size)?;
        Ok(())
    }

    /// Moves the edges to `to`, from `from` or from wherever they are now.
    pub(super) fn animate(
        &self,
        gfx: &Gfx,
        from: Option<Reveal>,
        to: Reveal,
        duration: TimeSpan,
        easing: &CompositionEasingFunction,
    ) -> Result<()> {
        let c = &gfx.compositor;
        let (offset, size) = self.rect(to);
        let from = from.map(|reveal| self.rect(reveal));
        for (property, start, end) in [
            (h!("Offset"), from.map(|rect| rect.0), offset),
            (h!("Size"), from.map(|rect| rect.1), size),
        ] {
            let animation = c.CreateVector2KeyFrameAnimation()?;
            animation.SetDuration(duration)?;
            match start {
                Some(start) => animation.InsertKeyFrame(0.0, start)?,
                None => animation.InsertExpressionKeyFrame(0.0, h!("this.StartingValue"))?,
            }
            animation.InsertKeyFrameWithEasingFunction(1.0, end, easing)?;
            self.shape.StartAnimation(property, &animation)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grown_notch_covers_the_island_and_stays_on_screen() {
        let island = Span {
            left: 800.0,
            right: 1100.0,
        };
        let span = merged_span(island, 430.0, 1920.0, 1.0);
        assert_eq!((span.left, span.right), (723.0, 1177.0));
        let wide = merged_span(island, 200.0, 1920.0, 1.0);
        assert_eq!((wide.left, wide.right), (788.0, 1112.0));
        let edge = Span {
            left: 0.0,
            right: 100.0,
        };
        assert_eq!(merged_span(edge, 430.0, 1920.0, 1.0).left, 0.0);
    }

    #[test]
    fn the_colour_follows_the_vivid_part_of_the_artwork() {
        // Three grey pixels and one red one, as BGRA.
        let mut bgra = [128, 128, 128, 255].repeat(3);
        bgra.extend([0, 0, 230, 255]);
        let image = IconImage {
            width: 2,
            height: 2,
            bgra,
        };
        let [red, green, blue] = tint_of(Some(&image), false);
        assert!(red > 60 && red > green + 30 && red > blue + 30 && red <= 78);
        assert_eq!(tint_of(None, false), [13, 27, 52]);
    }
}
