//! The network menu under the network icon, as macOS shows its Wi-Fi menu:
//! what the computer is connected through, then Windows' own list of other
//! networks and its network settings.

use anyhow::Result;
use muelle_shell::status::Network;
use windows::{UI::Composition::VisualCollection, core::Interface};

use crate::{gfx::Gfx, strings};

use super::{
    IslandAction, MenuBar, Span, glyph,
    island::IslandGeometry,
    paint::{add_rounded_box, add_visual},
};

/// Width of the menu, in pixels at 96 DPI.
const WIDTH: f32 = 250.0;
/// Space above the title and below the last row.
const PAD_TOP: f32 = 10.0;
const PAD_BOTTOM: f32 = 8.0;
const TITLE_ROW: f32 = 26.0;
/// The current connection: its icon, name and state.
const CONNECTION_ROW: f32 = 44.0;
const SEPARATOR_ROW: f32 = 9.0;
const ACTION_ROW: f32 = 28.0;
const INSET: f32 = 14.0;

/// Whether `network` is a connection to show a row for.
fn connected(network: Network) -> bool {
    matches!(network, Network::Wifi { .. } | Network::Ethernet)
}

/// The menu's height, in pixels at 96 DPI.
pub(super) fn network_panel_height(network: Network) -> f32 {
    PAD_TOP
        + TITLE_ROW
        + if connected(network) {
            CONNECTION_ROW
        } else {
            0.0
        }
        + SEPARATOR_ROW
        + 2.0 * ACTION_ROW
        + PAD_BOTTOM
}

/// Where the menu hangs: centred under the icon at `center`, inside the bar
/// of `width` physical pixels.
pub(super) fn network_span_under(center: f32, width: f32, scale: f32) -> Span {
    let px = |value: f32| (value * scale).round();
    let menu = px(WIDTH);
    let margin = px(8.0);
    let left = (center - menu / 2.0)
        .round()
        .clamp(margin, (width - margin - menu).max(margin));
    Span {
        left,
        right: left + menu,
    }
}

fn title(network: Network) -> &'static str {
    let text = strings::text();
    match network {
        Network::Wifi { .. } => text.network_wifi,
        Network::Ethernet => text.network_ethernet,
        Network::Airplane => text.network_airplane,
        Network::Offline => text.network_offline,
    }
}

impl MenuBar {
    pub(super) fn draw_network_panel(
        &mut self,
        gfx: &Gfx,
        layers: &VisualCollection,
        geometry: IslandGeometry,
    ) -> Result<()> {
        let px = |v| geometry.px(v);
        let c = &gfx.compositor;
        let ink = geometry.ink();
        let network = self.status.network;
        let text = strings::text();
        let room = geometry.width - px(2.0 * INSET);
        let mut y = px(PAD_TOP);

        let label = gfx.text_brush_fitted(title(network), geometry.scale, 13.0, true, ink, room)?;
        add_visual(
            c,
            layers,
            &label.brush.cast()?,
            px(INSET),
            y + (px(TITLE_ROW) - label.height) / 2.0,
            label.width,
            label.height,
        )?;
        y += px(TITLE_ROW);

        if connected(network) {
            let icon = match network {
                Network::Wifi { bars, has_internet } => {
                    gfx.wifi_brush(bars, has_internet, geometry.scale, ink)?
                }
                _ => gfx.glyph_brush(&[(glyph::ETHERNET, 1.0)], geometry.scale, ink)?,
            };
            let disc = px(28.0);
            let row = px(CONNECTION_ROW);
            add_rounded_box(
                c,
                layers,
                px(INSET),
                y + (row - disc) / 2.0,
                disc,
                disc,
                disc / 2.0,
                geometry.control_fill(),
                None,
            )?;
            add_visual(
                c,
                layers,
                &icon.brush.cast()?,
                px(INSET) + (disc - icon.width) / 2.0,
                y + (row - icon.height) / 2.0,
                icon.width,
                icon.height,
            )?;
            let left = px(INSET) + disc + px(10.0);
            let width = geometry.width - left - px(INSET);
            let name = self.network_name.as_deref().unwrap_or(title(network));
            let name = gfx.text_brush_fitted(name, geometry.scale, 12.5, false, ink, width)?;
            let internet = !matches!(
                network,
                Network::Wifi {
                    has_internet: false,
                    ..
                }
            );
            let state = gfx.text_brush_fitted(
                if internet {
                    text.network_connected
                } else {
                    text.network_no_internet
                },
                geometry.scale,
                10.5,
                false,
                ink,
                width,
            )?;
            let lines = name.height + state.height;
            let top = y + (row - lines) / 2.0;
            add_visual(
                c,
                layers,
                &name.brush.cast()?,
                left,
                top,
                name.width,
                name.height,
            )?;
            add_visual(
                c,
                layers,
                &state.brush.cast()?,
                left,
                top + name.height,
                state.width,
                state.height,
            )?
            .SetOpacity(0.6)?;
            y += row;
        }

        add_rounded_box(
            c,
            layers,
            px(INSET),
            y + (px(SEPARATOR_ROW) - px(1.0)) / 2.0,
            room,
            px(1.0).max(1.0),
            0.0,
            geometry.border(),
            None,
        )?;
        y += px(SEPARATOR_ROW);

        for (label, action) in [
            (text.network_other, IslandAction::NetworkList),
            (text.network_settings, IslandAction::NetworkSettings),
        ] {
            let row = px(ACTION_ROW);
            let label = gfx.text_brush_fitted(label, geometry.scale, 12.5, false, ink, room)?;
            add_visual(
                c,
                layers,
                &label.brush.cast()?,
                px(INSET),
                y + (row - label.height) / 2.0,
                label.width,
                label.height,
            )?
            .SetOpacity(0.88)?;
            self.island_hits
                .push(geometry.hit(px(6.0), y, geometry.width - px(12.0), row, action));
            y += row;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_network_menu_shows_a_connection_row_only_when_connected() {
        let wifi = network_panel_height(Network::Wifi {
            bars: 3,
            has_internet: true,
        });
        assert_eq!(wifi, network_panel_height(Network::Ethernet));
        assert_eq!(
            wifi - CONNECTION_ROW,
            network_panel_height(Network::Offline)
        );
        assert_eq!(
            network_panel_height(Network::Offline),
            network_panel_height(Network::Airplane)
        );
    }

    #[test]
    fn the_network_menu_hangs_under_its_icon_inside_the_bar() {
        // Centred under an icon in the middle of the bar.
        let span = network_span_under(1000.0, 3840.0, 1.0);
        assert_eq!((span.left, span.right), (875.0, 1125.0));
        // Near the right edge, it stays 8 pixels inside.
        let span = network_span_under(3830.0, 3840.0, 1.0);
        assert_eq!(span.right, 3832.0);
        // At 175%, everything scales.
        let span = network_span_under(3000.0, 3840.0, 1.75);
        assert_eq!(span.width(), (250.0f32 * 1.75).round());
    }
}
