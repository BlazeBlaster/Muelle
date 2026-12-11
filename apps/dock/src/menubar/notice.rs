//! The Claude Code notice the notch grows into: what finished or what is
//! asking for permission, with the buttons to answer from the bar.

use anyhow::Result;
use windows::{
    UI::Composition::VisualCollection,
    Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer},
    core::Interface,
};

use super::{
    Island, IslandAction, Look, MenuBar, NOTICE_HEIGHT, NOTICE_TIMER, NOTICE_WIDTH, Span,
    island::IslandGeometry,
    merged::{Reveal, content_span, merged_span, merged_surface, tint_of},
    paint::{add_rounded_box, add_visual, rgba},
};
use crate::{
    claude::{self, Answer, Kind, Notice},
    gfx::{Gfx, Ink},
    strings,
    usage::{self, Provider},
};

const POLL_MS: u32 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoticeButton {
    Allow,
    Deny,
    /// Brings Claude Code's window to the front.
    View,
}

impl MenuBar {
    /// Shows, replaces or closes the notice after the files changed.
    pub fn claude_changed(&mut self, gfx: &Gfx) -> Result<()> {
        // A copy on another display shows no notices of its own.
        if self.mirror.is_some() {
            return Ok(());
        }
        let mut next = claude::pending();
        // With no bar to show it, Claude Code asks in its own window.
        if !(self.widgets.claude_notices && self.visible) {
            while let Some(notice) = next {
                claude::answer(&notice, Answer::Pass);
                next = claude::pending();
            }
        }
        match next {
            Some(notice) => self.show_notice(gfx, notice),
            None => self.close_notice(gfx),
        }
    }

    fn show_notice(&mut self, gfx: &Gfx, notice: Notice) -> Result<()> {
        // SAFETY: A timer of our own live window.
        unsafe { SetTimer(Some(self.hwnd), NOTICE_TIMER, POLL_MS, None) };
        if !self.notice_closing && self.notice.as_ref() == Some(&notice) {
            return Ok(());
        }
        self.cancel_island_hover();
        self.cancel_panel_close();
        self.notice = Some(notice);
        self.notice_closing = false;
        self.panel = Some(Island::Notice);
        if self.auto_hide && !self.revealed {
            self.hover(gfx, true)?;
        }
        self.refresh(gfx)
    }

    fn close_notice(&mut self, gfx: &Gfx) -> Result<()> {
        // SAFETY: A timer of our own live window.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), NOTICE_TIMER);
        }
        if self.notice.is_none() || self.notice_closing {
            return Ok(());
        }
        self.notice_closing = true;
        self.dismiss_island(gfx)?;
        if self.panel.is_none() {
            self.forget_closed_notice();
        }
        Ok(())
    }

    /// Once the closing movement ends, the notice is gone.
    pub(super) fn forget_closed_notice(&mut self) {
        if self.notice_closing {
            self.notice = None;
            self.notice_closing = false;
        }
    }

    /// Whether a notice is up, so pointer movements must not close the popup.
    pub(super) fn holds_notice(&self) -> bool {
        self.notice.is_some() && !self.notice_closing
    }

    pub(super) fn press_notice(&mut self, gfx: &Gfx, button: NoticeButton) -> Result<()> {
        let Some(notice) = self.notice.clone() else {
            return Ok(());
        };
        if button == NoticeButton::View && notice.window != 0 {
            muelle_shell::launcher::activate(&[notice.window]);
        }
        claude::answer(
            &notice,
            match button {
                NoticeButton::Allow => Answer::Allow,
                NoticeButton::Deny => Answer::Deny,
                NoticeButton::View => Answer::Pass,
            },
        );
        self.claude_changed(gfx)
    }

    /// Draws the notice under the island, or on its own without one.
    pub(super) fn draw_notice(
        &mut self,
        gfx: &Gfx,
        look: &Look,
        layers: &VisualCollection,
        width: f32,
        bar_height: f32,
        row: Span,
    ) -> Result<()> {
        let Some(notice) = look.notice.as_ref() else {
            return Ok(());
        };
        let px = |logical: f32| (logical * look.scale).round();
        let c = &gfx.compositor;
        let height = px(NOTICE_HEIGHT);
        self.panel_span = merged_span(row, px(NOTICE_WIDTH), width, look.scale);
        let group = c.CreateContainerVisual()?;
        let (content, shape, clip) = merged_surface(
            gfx,
            look,
            &group.Children()?,
            self.panel_span,
            bar_height,
            height,
            tint_of(None, look.light),
        )?;
        let geometry =
            IslandGeometry::new(content_span(self.panel_span, look.scale), bar_height, look);
        self.draw_notice_content(gfx, &content, geometry, notice)?;
        layers.InsertAtTop(&group)?;
        let closed = Reveal {
            left: row.left,
            width: row.width(),
            height: bar_height,
        };
        self.animate_merged(gfx, look, &shape, &clip, closed)?;
        self.merged_clip = Some(clip);
        self.panel_visual = Some(group);
        Ok(())
    }

    fn draw_notice_content(
        &mut self,
        gfx: &Gfx,
        layers: &VisualCollection,
        geometry: IslandGeometry,
        notice: &Notice,
    ) -> Result<()> {
        let px = |v| geometry.px(v);
        let c = &gfx.compositor;
        let ink = geometry.ink();
        let scale = geometry.scale;
        let text = strings::text();
        let inset = px(18.0);

        // First line: Claude's mark, what happened and where.
        let mut left = inset;
        if let Some(logo) = usage::logo(Provider::Claude) {
            let side = px(16.0);
            let brush = gfx.icon_brush(logo, side as u32)?;
            add_visual(c, layers, &brush.cast()?, left, px(13.0), side, side)?;
            left += side + px(8.0);
        }
        let title = gfx.text_brush_sized(
            match notice.kind {
                Kind::Permission => text.claude_permission,
                Kind::Question => text.claude_question,
                Kind::Done => text.claude_done,
            },
            scale,
            13.0,
            true,
            ink,
        )?;
        add_visual(
            c,
            layers,
            &title.brush.cast()?,
            left,
            px(21.0) - title.height / 2.0,
            title.width,
            title.height,
        )?;
        left += title.width + px(10.0);
        if !notice.project.is_empty() {
            let project = gfx.text_brush_fitted(
                &notice.project,
                scale,
                11.5,
                false,
                ink,
                (geometry.width - inset - left).max(px(1.0)),
            )?;
            add_visual(
                c,
                layers,
                &project.brush.cast()?,
                left,
                px(21.0) - project.height / 2.0,
                project.width,
                project.height,
            )?
            .SetOpacity(0.6)?;
        }

        // Second line: the command, and the buttons from the right edge.
        let line_y = px(54.0);
        let button_height = px(28.0);
        let permission = notice.kind == Kind::Permission;
        let detail = match notice.kind {
            Kind::Permission => notice.detail.as_str(),
            Kind::Question => text.claude_answer_there,
            Kind::Done => text.claude_ready,
        };
        let buttons: &[(NoticeButton, &str)] = match notice.kind {
            Kind::Permission => &[
                (NoticeButton::Allow, text.notice_allow),
                (NoticeButton::Deny, text.notice_cancel),
                (NoticeButton::View, text.notice_view),
            ],
            Kind::Question => &[(NoticeButton::View, text.notice_view)],
            Kind::Done => &[(NoticeButton::View, text.notice_open)],
        };
        let labels = buttons
            .iter()
            .map(|&(button, label)| {
                let filled = button == NoticeButton::Allow || !permission;
                let ink = if filled { Ink::Light } else { ink };
                Ok((button, gfx.text_brush_sized(label, scale, 11.5, true, ink)?))
            })
            .collect::<Result<Vec<_>>>()?;
        let buttons_width: f32 = labels
            .iter()
            .map(|(_, label)| label.width + px(24.0) + px(6.0))
            .sum();
        let room = (geometry.width - 2.0 * inset - buttons_width - px(6.0)).max(px(1.0));
        let whole = gfx.text_brush_sized(detail, scale, 12.0, false, ink)?;
        let fits = whole.width <= room;
        let shown = if fits {
            whole
        } else {
            gfx.text_brush_fitted(detail, scale, 12.0, false, ink, room)?
        };
        add_visual(
            c,
            layers,
            &shown.brush.cast()?,
            inset,
            line_y - shown.height / 2.0,
            shown.width,
            shown.height,
        )?
        .SetOpacity(0.78)?;

        let mut right = geometry.width - px(16.0);
        for (button, label) in labels {
            let width = label.width + px(24.0);
            let x = right - width;
            let y = line_y - button_height / 2.0;
            // Nothing is granted unread: a command cut short can only be
            // looked at or refused.
            let enabled = button != NoticeButton::Allow || (notice.complete && fits);
            let fill = match button {
                NoticeButton::Allow => Some(rgba(37, 99, 235, if enabled { 255 } else { 90 })),
                NoticeButton::Deny => Some(geometry.control_fill()),
                NoticeButton::View if !permission => Some(rgba(37, 99, 235, 255)),
                NoticeButton::View => None,
            };
            if let Some(fill) = fill {
                add_rounded_box(
                    c,
                    layers,
                    x,
                    y,
                    width,
                    button_height,
                    button_height / 2.0,
                    fill,
                    None,
                )?;
            }
            add_visual(
                c,
                layers,
                &label.brush.cast()?,
                x + px(12.0),
                y + (button_height - label.height) / 2.0,
                label.width,
                label.height,
            )?
            .SetOpacity(if enabled { 1.0 } else { 0.4 })?;
            if enabled {
                self.island_hits.push(geometry.hit(
                    x,
                    y,
                    width,
                    button_height,
                    IslandAction::Notice(button),
                ));
            }
            right = x - px(6.0);
        }
        Ok(())
    }
}
