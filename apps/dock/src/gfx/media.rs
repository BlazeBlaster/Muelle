//! Vector transport icons for the music popup: shuffle (2 states) and repeat
//! (Off, All, One), drawn with Direct2D so every state stays crisp at any DPI
//! on both Windows 10 and Windows 11 without relying on optional font glyphs.

use super::*;
use crate::media::RepeatMode;
use windows::Win32::Graphics::Direct2D::{
    Common::{D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN},
    D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_SOLID, D2D1_LINE_JOIN_ROUND,
    D2D1_STROKE_STYLE_PROPERTIES, ID2D1Brush, ID2D1Factory, ID2D1StrokeStyle,
};

impl Gfx {
    /// Shuffle transport icon: crossing arrows when active, crossed out when off.
    pub fn shuffle_brush(&self, active: bool, scale: f32, ink: Ink) -> Result<LabelBrush> {
        let side = (18.0 * scale).round().max(1.0);
        let brush = self.draw(side as u32, side as u32, |dc| {
            paint_shuffle(dc, side, active, ink)
        })?;
        Ok(LabelBrush {
            brush,
            width: side,
            height: side,
        })
    }

    /// Repeat transport icon: loop arrows (All), slashed loop (Off), or loop
    /// with a `"1"` badge (One).
    pub fn repeat_brush(&self, mode: RepeatMode, scale: f32, ink: Ink) -> Result<LabelBrush> {
        let side = (18.0 * scale).round().max(1.0);
        let brush = self.draw(side as u32, side as u32, |dc| {
            paint_repeat(dc, side, mode, ink)
        })?;
        Ok(LabelBrush {
            brush,
            width: side,
            height: side,
        })
    }
}

struct MediaPen<'a> {
    dc: &'a ID2D1DeviceContext,
    factory: ID2D1Factory,
    unit: f32,
    stroke: f32,
    round: ID2D1StrokeStyle,
    ink: ID2D1Brush,
    clear: ID2D1Brush,
}

impl<'a> MediaPen<'a> {
    fn new(dc: &'a ID2D1DeviceContext, side: f32, ink: Ink) -> Result<Self> {
        let unit = side / 20.0;
        let stroke = (1.65 * unit).max(1.2);
        // SAFETY: Factory, stroke style and brushes belong to the live drawing context.
        unsafe {
            let factory = dc.GetFactory()?;
            let round = factory.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 1.0,
                    dashStyle: D2D1_DASH_STYLE_SOLID,
                    dashOffset: 0.0,
                },
                None,
            )?;
            let ink_brush: ID2D1Brush = dc.CreateSolidColorBrush(&ink.color(), None)?.cast()?;
            let clear: ID2D1Brush = dc.CreateSolidColorBrush(&TRANSPARENT, None)?.cast()?;
            Ok(Self {
                dc,
                factory,
                unit,
                stroke,
                round,
                ink: ink_brush,
                clear,
            })
        }
    }

    fn pt(&self, x: f32, y: f32) -> Vector2 {
        Vector2::new(x * self.unit, y * self.unit)
    }

    fn stroke_polyline(&self, points: &[(f32, f32)], brush: &ID2D1Brush, width: f32) -> Result<()> {
        let Some(&(first_x, first_y)) = points.first() else {
            return Ok(());
        };
        // SAFETY: Path geometry and sink stay alive for the drawing call.
        unsafe {
            let path = self.factory.CreatePathGeometry()?;
            let sink = path.Open()?;
            sink.BeginFigure(self.pt(first_x, first_y), D2D1_FIGURE_BEGIN_HOLLOW);
            for &(x, y) in &points[1..] {
                sink.AddLine(self.pt(x, y));
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            sink.Close()?;
            self.dc.DrawGeometry(&path, brush, width, Some(&self.round));
        }
        Ok(())
    }

    fn draw_slash(&self) {
        let start = self.pt(2.8, 2.8);
        let end = self.pt(17.2, 17.2);
        // SAFETY: Brushes and stroke style live for both drawing calls, and the
        // blend mode is always restored before returning.
        unsafe {
            self.dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
            self.dc.DrawLine(
                start,
                end,
                &self.clear,
                self.stroke * 2.4,
                Some(&self.round),
            );
            self.dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
            self.dc
                .DrawLine(start, end, &self.ink, self.stroke, Some(&self.round));
        }
    }
}

fn paint_shuffle(dc: &ID2D1DeviceContext, side: f32, active: bool, ink: Ink) -> Result<()> {
    let pen = MediaPen::new(dc, side, ink)?;
    // SAFETY: Path geometry and brushes stay alive through the drawing calls.
    unsafe {
        let path = pen.factory.CreatePathGeometry()?;
        let sink = path.Open()?;
        // Bottom-left to top-right S-curve.
        sink.BeginFigure(pen.pt(2.8, 14.4), D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: pen.pt(7.6, 14.4),
            point2: pen.pt(11.4, 5.6),
            point3: pen.pt(16.6, 5.6),
        });
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        // Top-left to bottom-right S-curve.
        sink.BeginFigure(pen.pt(2.8, 5.6), D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: pen.pt(7.6, 5.6),
            point2: pen.pt(11.4, 14.4),
            point3: pen.pt(16.6, 14.4),
        });
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()?;
        dc.DrawGeometry(&path, &pen.ink, pen.stroke, Some(&pen.round));
    }
    pen.stroke_polyline(
        &[(14.0, 3.2), (16.8, 5.6), (14.0, 8.0)],
        &pen.ink,
        pen.stroke,
    )?;
    pen.stroke_polyline(
        &[(14.0, 12.0), (16.8, 14.4), (14.0, 16.8)],
        &pen.ink,
        pen.stroke,
    )?;
    if !active {
        pen.draw_slash();
    }
    Ok(())
}

fn paint_repeat(dc: &ID2D1DeviceContext, side: f32, mode: RepeatMode, ink: Ink) -> Result<()> {
    let pen = MediaPen::new(dc, side, ink)?;
    // SAFETY: Path geometry and brushes stay alive through the drawing calls.
    unsafe {
        let path = pen.factory.CreatePathGeometry()?;
        let sink = path.Open()?;
        // Upper loop arc ending in a right-pointing arrow.
        sink.BeginFigure(pen.pt(3.8, 11.4), D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: pen.pt(2.5, 8.2),
            point2: pen.pt(4.4, 4.6),
            point3: pen.pt(8.0, 4.6),
        });
        sink.AddLine(pen.pt(14.2, 4.6));
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        // Lower loop arc (180° symmetric) ending in a left-pointing arrow.
        sink.BeginFigure(pen.pt(16.2, 8.6), D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: pen.pt(17.5, 11.8),
            point2: pen.pt(15.6, 15.4),
            point3: pen.pt(12.0, 15.4),
        });
        sink.AddLine(pen.pt(5.8, 15.4));
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()?;
        dc.DrawGeometry(&path, &pen.ink, pen.stroke, Some(&pen.round));
    }
    pen.stroke_polyline(
        &[(11.8, 2.3), (14.4, 4.6), (11.8, 6.9)],
        &pen.ink,
        pen.stroke,
    )?;
    pen.stroke_polyline(
        &[(8.2, 13.1), (5.6, 15.4), (8.2, 17.7)],
        &pen.ink,
        pen.stroke,
    )?;
    match mode {
        RepeatMode::All => {}
        RepeatMode::Off => pen.draw_slash(),
        RepeatMode::One => {
            let center = pen.pt(14.2, 14.2);
            let cutout = D2D1_ELLIPSE {
                point: center,
                radiusX: 5.1 * pen.unit,
                radiusY: 5.1 * pen.unit,
            };
            let badge = D2D1_ELLIPSE {
                point: center,
                radiusX: 4.1 * pen.unit,
                radiusY: 4.1 * pen.unit,
            };
            // SAFETY: Blend mode is paired and restored to SOURCE_OVER below.
            unsafe {
                dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
                dc.FillEllipse(&cutout, &pen.clear);
                dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
                dc.FillEllipse(&badge, &pen.ink);
                dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
            }
            let drawn = pen.stroke_polyline(
                &[(13.2, 13.1), (14.4, 12.0), (14.4, 16.3)],
                &pen.clear,
                (1.35 * pen.unit).max(1.1),
            );
            // SAFETY: Always restore SOURCE_OVER even if stroking returned an error.
            unsafe {
                dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
            }
            drawn?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Offscreen compositor surfaces only; no desktop or settings changes"]
    fn shuffle_and_repeat_icons_render_at_every_scale_and_state() -> Result<()> {
        use windows::Win32::System::WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        };
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?;
        for scale in [1.0, 1.25, 1.5, 2.0] {
            for ink in [Ink::Light, Ink::Dark] {
                for active in [false, true] {
                    let icon = gfx.shuffle_brush(active, scale, ink)?;
                    assert!(icon.width > 0.0 && icon.height == icon.width);
                    assert!(icon.brush.Surface().is_ok());
                }
                for mode in [RepeatMode::Off, RepeatMode::All, RepeatMode::One] {
                    let icon = gfx.repeat_brush(mode, scale, ink)?;
                    assert!(icon.width > 0.0 && icon.height == icon.width);
                    assert!(icon.brush.Surface().is_ok());
                }
            }
        }
        Ok(())
    }
}
