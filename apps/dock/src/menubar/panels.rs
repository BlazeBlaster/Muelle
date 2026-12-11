//! The island's popups: AI usage, the music player, the volume capsule and
//! the progress bar.

use anyhow::Result;
use std::time::Instant;
use windows::{
    UI::Composition::{CompositionSurfaceBrush, SpriteVisual, VisualCollection},
    core::Interface,
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    gfx::Gfx,
    media::{Control as MediaControl, RepeatMode, Track},
    strings,
};

use super::{
    Island, IslandAction, Look, MenuBar, ProgressControls, Span, UsageViewport, VolumeControls,
    VolumeTrack, glyph,
    island::{IslandGeometry, IslandProvider, track_title},
    paint::{
        add_panel_text, add_rounded_box, add_visual, draw_usage_row, retained_rounded_box, rgba,
        usage_row_height,
    },
};

impl MenuBar {
    pub(super) fn draw_usage_panel(
        &mut self,
        gfx: &Gfx,
        content: &VisualCollection,
        geometry: IslandGeometry,
        island_height: f32,
        look: &Look,
        providers: &[IslandProvider<'_>],
    ) -> Result<()> {
        let c = &gfx.compositor;
        let scale = geometry.scale;
        let px = |v| geometry.px(v);
        let island_width = geometry.width;
        let ink = geometry.ink();
        let title = strings::text();
        add_panel_text(
            gfx,
            content,
            title.usage_title,
            px(28.0),
            px(15.0),
            scale,
            13.0,
            true,
            ink,
            0.94,
        )?;
        let button_text = if look.usage_refreshing {
            title.usage_refreshing
        } else {
            title.usage_refresh
        };
        let button_label = gfx.text_brush_sized(button_text, scale, 11.5, true, ink)?;
        let button_width = button_label.width + px(20.0);
        let button_height = px(27.0);
        let button_left = island_width - px(23.0) - button_width;
        let button_top = px(8.0);
        add_rounded_box(
            c,
            content,
            button_left,
            button_top,
            button_width,
            button_height,
            px(13.5),
            geometry.control_fill(),
            Some(geometry.border()),
        )?;
        add_visual(
            c,
            content,
            &button_label.brush.cast()?,
            button_left + px(10.0),
            button_top + (button_height - button_label.height) / 2.0,
            button_label.width,
            button_label.height,
        )?;
        if !look.usage_refreshing {
            self.island_hits.push(geometry.hit(
                button_left,
                button_top,
                button_width,
                button_height,
                IslandAction::Refresh,
            ));
        }
        let body_top = px(42.0);
        let body_height = (island_height - body_top - px(26.0)).max(0.0);
        let content_height = px((look.panel_content_height() - 68.0).max(0.0));
        let maximum = ((content_height - body_height) / scale).max(0.0);
        self.usage_scroll = self.usage_scroll.clamp(0.0, maximum);
        let viewport = c.CreateContainerVisual()?;
        viewport.SetOffset(Vector3::new(0.0, body_top, 0.0))?;
        viewport.SetSize(Vector2::new(island_width, body_height))?;
        viewport.SetClip(&c.CreateInsetClip()?)?;
        let body = c.CreateContainerVisual()?;
        body.SetSize(Vector2::new(island_width, content_height))?;
        body.SetOffset(Vector3::new(0.0, -px(self.usage_scroll), 0.0))?;
        viewport.Children()?.InsertAtTop(&body)?;
        content.InsertAtTop(&viewport)?;
        let rows = body.Children()?;
        let mut row_top = 6.0;
        for (index, (provider, usage, accent)) in providers.iter().enumerate() {
            let y = px(row_top);
            row_top += usage_row_height(usage);
            if index > 0 {
                let inset = px(23.0);
                add_visual(
                    c,
                    &rows,
                    &c.CreateColorBrushWithColor(geometry.border())?.cast()?,
                    inset,
                    y - px(6.0),
                    island_width - 2.0 * inset,
                    1.0,
                )?;
            }
            draw_usage_row(
                gfx,
                &rows,
                *provider,
                usage,
                *accent,
                scale,
                look.light,
                island_width,
                y,
            )?;
        }
        let bounds = (
            geometry.left,
            geometry.top + body_top,
            geometry.left + island_width,
            geometry.top + body_top + body_height,
        );
        if maximum > 0.0 {
            let [up, down] = [
                ('\u{E70E}', body_top + px(2.0), -1),
                ('\u{E70D}', body_top + body_height - px(22.0), 1),
            ]
            .map(|(symbol, top, direction)| -> Result<SpriteVisual> {
                let label = gfx.glyph_brush(&[(symbol, 1.0)], scale * 0.7, ink)?;
                let visual = add_visual(
                    c,
                    content,
                    &label.brush.cast()?,
                    island_width - px(22.0) + (px(18.0) - label.width) / 2.0,
                    top + (px(20.0) - label.height) / 2.0,
                    label.width,
                    label.height,
                )?;
                self.island_hits.push(geometry.hit(
                    island_width - px(22.0),
                    top,
                    px(18.0),
                    px(20.0),
                    IslandAction::ScrollUsage(direction),
                ));
                Ok(visual)
            });
            self.usage_viewport = Some(UsageViewport {
                content: body,
                maximum,
                scale,
                bounds,
                up: up?,
                down: down?,
            });
            self.position_usage_body()?;
        }
        // One source-neutral timestamp must not make older observations look fresh.
        let oldest_age = providers
            .iter()
            .filter_map(|provider| provider.1.age_minutes())
            .max();
        if let Some(minutes) = oldest_age {
            let status = format!("{} {minutes} min", title.usage_updated);
            let label = gfx.text_brush_sized(&status, scale, 11.0, false, ink)?;
            add_visual(
                c,
                content,
                &label.brush.cast()?,
                (island_width - label.width) / 2.0,
                island_height - px(21.0),
                label.width,
                label.height,
            )?
            .SetOpacity(0.53)?;
        }
        Ok(())
    }

    pub(super) fn draw_player(
        &mut self,
        gfx: &Gfx,
        layers: &VisualCollection,
        geometry: IslandGeometry,
        track: &Track,
        cover: Option<&CompositionSurfaceBrush>,
    ) -> Result<()> {
        let px = |v| geometry.px(v);
        let c = &gfx.compositor;
        let ink = geometry.ink();
        let selected = track
            .players
            .iter()
            .position(|player| player.id == track.player);
        let source = selected.map(|index| {
            let name = &track.players[index].name;
            let name = if name.is_empty() {
                strings::text().media_title
            } else {
                name
            };
            if track.players.len() > 1 {
                format!("{name} · {}/{}", index + 1, track.players.len())
            } else {
                name.to_owned()
            }
        });
        let multiple = track.players.len() > 1;
        let label = gfx.text_brush_fitted(
            source.as_deref().unwrap_or(strings::text().media_title),
            geometry.scale,
            12.5,
            true,
            ink,
            geometry.width - px(if multiple { 156.0 } else { 78.0 }),
        )?;
        add_visual(
            c,
            layers,
            &label.brush.cast()?,
            px(26.0),
            px(15.0),
            label.width,
            label.height,
        )?
        .SetOpacity(0.88)?;
        for (direction, glyph, right) in [(-1, '\u{E76B}', 114.0), (1, '\u{E76C}', 82.0)] {
            if let Some(id) = track.adjacent_player(direction) {
                let x = geometry.width - px(right);
                let size = px(28.0);
                add_rounded_box(
                    c,
                    layers,
                    x,
                    px(9.0),
                    size,
                    size,
                    px(7.0),
                    geometry.control_fill(),
                    Some(geometry.border()),
                )?;
                let symbol = gfx.glyph_brush(&[(glyph, 0.75)], geometry.scale, ink)?;
                add_visual(
                    c,
                    layers,
                    &symbol.brush.cast()?,
                    x + (size - symbol.width) / 2.0,
                    px(9.0) + (size - symbol.height) / 2.0,
                    symbol.width,
                    symbol.height,
                )?;
                self.island_hits.push(geometry.hit(
                    x,
                    px(9.0),
                    size,
                    size,
                    IslandAction::Player(id),
                ));
            }
        }
        let chevron = gfx.glyph_brush(&[('', 0.72)], geometry.scale, ink)?;
        let x = geometry.width - px(22.0) - chevron.width;
        add_visual(
            c,
            layers,
            &chevron.brush.cast()?,
            x,
            (px(46.0) - chevron.height) / 2.0,
            chevron.width,
            chevron.height,
        )?;
        self.island_hits.push(geometry.hit(
            x - px(6.0),
            px(7.0),
            chevron.width + px(12.0),
            px(32.0),
            IslandAction::Toggle(Island::Music),
        ));
        let tile = px(34.0);
        if let Some(cover) = cover {
            add_visual(c, layers, &cover.cast()?, px(25.0), px(46.0), tile, tile)?;
        }
        let available = geometry.width - px(91.0);
        let title = gfx.text_brush_fitted(
            track_title(track),
            geometry.scale,
            13.0,
            true,
            ink,
            available,
        )?;
        let title_y = if track.artist.trim().is_empty() {
            px(63.0) - title.height / 2.0
        } else {
            px(47.0)
        };
        add_visual(
            c,
            layers,
            &title.brush.cast()?,
            px(69.0),
            title_y,
            title.width,
            title.height,
        )?;
        if !track.artist.trim().is_empty() {
            let artist =
                gfx.text_brush_fitted(&track.artist, geometry.scale, 11.0, false, ink, available)?;
            add_visual(
                c,
                layers,
                &artist.brush.cast()?,
                px(69.0),
                px(65.0),
                artist.width,
                artist.height,
            )?
            .SetOpacity(0.69)?;
        }
        let center = geometry.width / 2.0;
        let transport = [
            (
                MediaControl::Shuffle,
                gfx.shuffle_brush(track.shuffle, geometry.scale, ink)?,
                track.shuffle_enabled,
                if !track.shuffle_enabled {
                    0.30
                } else if track.shuffle {
                    1.0
                } else {
                    0.72
                },
                -88.0,
            ),
            (
                MediaControl::Previous,
                gfx.glyph_brush(&[('\u{E892}', 1.0)], geometry.scale, ink)?,
                track.previous,
                if track.previous { 1.0 } else { 0.30 },
                -44.0,
            ),
            (
                MediaControl::PlayPause,
                gfx.glyph_brush(
                    &[(
                        if track.playing {
                            '\u{E769}'
                        } else {
                            '\u{E768}'
                        },
                        1.0,
                    )],
                    geometry.scale,
                    ink,
                )?,
                track.toggle,
                if track.toggle { 1.0 } else { 0.30 },
                0.0,
            ),
            (
                MediaControl::Next,
                gfx.glyph_brush(&[('\u{E893}', 1.0)], geometry.scale, ink)?,
                track.next,
                if track.next { 1.0 } else { 0.30 },
                44.0,
            ),
            (
                MediaControl::Repeat,
                gfx.repeat_brush(track.repeat, geometry.scale, ink)?,
                track.repeat_enabled,
                if !track.repeat_enabled {
                    0.30
                } else if track.repeat != RepeatMode::Off {
                    1.0
                } else {
                    0.72
                },
                88.0,
            ),
        ];
        for (control, symbol, enabled, opacity, offset) in transport {
            let size = px(34.0);
            let x = center + px(offset) - size / 2.0;
            let y = px(89.0);
            let main = matches!(control, MediaControl::PlayPause);
            if main {
                add_rounded_box(
                    c,
                    layers,
                    x,
                    y,
                    size,
                    size,
                    size / 2.0,
                    geometry.control_fill(),
                    Some(geometry.border()),
                )?;
            }
            add_visual(
                c,
                layers,
                &symbol.brush.cast()?,
                x + (size - symbol.width) / 2.0,
                y + (size - symbol.height) / 2.0,
                symbol.width,
                symbol.height,
            )?
            .SetOpacity(opacity)?;
            if enabled {
                self.island_hits
                    .push(geometry.hit(x, y, size, size, IslandAction::Media(control)));
            }
        }
        self.draw_progress(gfx, layers, geometry, track)?;
        Ok(())
    }

    pub(super) fn draw_volume_capsule(
        &mut self,
        gfx: &Gfx,
        layers: &VisualCollection,
        geometry: IslandGeometry,
    ) -> Result<()> {
        let px = |v| geometry.px(v);
        let c = &gfx.compositor;
        let ink = geometry.ink();
        if let Some(volume) = self.status.volume {
            let symbol = if volume.muted {
                glyph::MUTE
            } else {
                glyph::VOLUME[volume.level.min(3) as usize]
            };
            let label = gfx.glyph_brush(&[(symbol, 1.0)], geometry.scale, ink)?;
            add_visual(
                c,
                layers,
                &label.brush.cast()?,
                (geometry.width - label.width) / 2.0,
                px(155.0) - label.height / 2.0,
                label.width,
                label.height,
            )?;
            self.island_hits.push(geometry.hit(
                (geometry.width - px(28.0)) / 2.0,
                px(141.0),
                px(28.0),
                px(28.0),
                IslandAction::Mute,
            ));
            let left = (geometry.width - px(4.0)) / 2.0;
            let top = px(34.0);
            let height = px(96.0);
            let percent = self.volume_target.unwrap_or(volume.percent);
            add_rounded_box(
                c,
                layers,
                left,
                top,
                px(4.0),
                height,
                px(2.0),
                geometry.control_fill(),
                None,
            )?;
            let (_, fill) = retained_rounded_box(
                c,
                layers,
                left,
                top,
                px(4.0),
                height,
                px(2.0),
                if geometry.light {
                    rgba(40, 48, 58, 220)
                } else {
                    rgba(240, 244, 250, 235)
                },
                None,
            )?;
            let label =
                gfx.text_brush_sized(&format!("{percent}%"), geometry.scale, 10.5, false, ink)?;
            let value = add_visual(
                c,
                layers,
                &label.brush.cast()?,
                (geometry.width - label.width) / 2.0,
                px(12.0),
                label.width,
                label.height,
            )?;
            value.SetOpacity(0.8)?;
            let mut controls = VolumeControls {
                fill,
                value,
                geometry,
                height,
                position_percent: None,
                label_percent: percent,
            };
            controls.move_to(percent)?;
            self.volume_controls = Some(controls);
            self.island_hits.push(geometry.hit(
                (geometry.width - px(28.0)) / 2.0,
                top - px(8.0),
                px(28.0),
                height + px(16.0),
                IslandAction::Volume(VolumeTrack {
                    center_x: geometry.left + geometry.width / 2.0,
                    top: geometry.top + top,
                    bottom: geometry.top + top + height,
                }),
            ));
        }
        Ok(())
    }

    pub(super) fn draw_progress(
        &mut self,
        gfx: &Gfx,
        layers: &VisualCollection,
        geometry: IslandGeometry,
        track: &Track,
    ) -> Result<()> {
        let px = |v| geometry.px(v);
        let c = &gfx.compositor;
        let width = (geometry.width - px(52.0)).max(px(1.0));
        let Some(timeline) = track.timeline else {
            let text = if self.status.volume.is_some() {
                strings::text().media_no_progress
            } else {
                strings::text().media_no_output
            };
            let label =
                gfx.text_brush_fitted(text, geometry.scale, 11.0, false, geometry.ink(), width)?;
            add_visual(
                c,
                layers,
                &label.brush.cast()?,
                px(26.0),
                px(135.0),
                label.width,
                label.height,
            )?
            .SetOpacity(0.55)?;
            return Ok(());
        };
        if track.seekable() {
            self.island_hits.push(geometry.hit(
                px(26.0),
                px(130.0),
                width,
                px(20.0),
                IslandAction::Seek(Span {
                    left: geometry.left + px(26.0),
                    right: geometry.left + px(26.0) + width,
                }),
            ));
        }
        add_rounded_box(
            c,
            layers,
            px(26.0),
            px(139.0),
            width,
            px(4.0),
            px(2.0),
            geometry.control_fill(),
            None,
        )?;
        let (_, fill) = retained_rounded_box(
            c,
            layers,
            px(26.0),
            px(139.0),
            width,
            px(4.0),
            px(2.0),
            if geometry.light {
                rgba(40, 48, 58, 220)
            } else {
                rgba(240, 244, 250, 235)
            },
            None,
        )?;
        let label = gfx.text_brush_sized("0:00", geometry.scale, 10.0, false, geometry.ink())?;
        let elapsed = add_visual(
            c,
            layers,
            &label.brush.cast()?,
            px(26.0),
            px(148.0),
            label.width,
            label.height,
        )?;
        let total = add_visual(
            c,
            layers,
            &label.brush.cast()?,
            px(26.0),
            px(148.0),
            label.width,
            label.height,
        )?;
        elapsed.SetOpacity(0.6)?;
        total.SetOpacity(0.6)?;
        let mut controls = ProgressControls {
            fill,
            elapsed,
            total,
            geometry,
            width,
            elapsed_seconds: None,
            total_seconds: None,
        };
        controls.paint(gfx, timeline, Instant::now())?;
        self.progress_controls = Some(controls);
        Ok(())
    }
}
