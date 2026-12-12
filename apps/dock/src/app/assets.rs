//! DPI/theme-aware icon and label cache; bounded shell asset delivery.

use anyhow::Result;
use muelle_core::frame::DockEdge;
use muelle_shell::{icons::IconImage, recycle_bin, tracker};

use crate::{assets::fallback_name, strings::text};

use super::{
    App, Asset, GROUP_LABEL_CHARS, Role, START_ID, WINDOW_TITLE_CHARS, preferences::explorer_id,
    shorten, window_of,
};

impl App {
    /// `wanted` is the pixel side icons are drawn at: their magnified size.
    pub(super) fn prepare_assets(
        &mut self,
        wanted: u32,
        scale: f32,
        look: crate::appearance::Look,
        edge: DockEdge,
    ) {
        let light = look.light;
        if self.assets_for != Some((scale, look, wanted, edge)) {
            self.assets.clear();
            self.remove_label = None;
            self.placeholder = None;
            self.assets_for = Some((scale, look, wanted, edge));
        }
        if self.remove_label.is_none() {
            self.remove_label = self.gfx.label_brush(text().remove, scale, light, edge).ok();
        }
        if self.placeholder.is_none() {
            self.placeholder = self.gfx.placeholder_brush(wanted, light).ok();
        }
        let all_entries = (self.config.dock_all_displays
            && self.config.dock_apps == muelle_config::DockApps::Display)
            .then(|| self.current_entries());
        let entries = all_entries.as_deref().unwrap_or(&self.entries);
        for entry in entries {
            // A separator is a line: no icon, no name.
            let Some(id) = entry.id.as_ref().filter(|_| entry.role != Role::Separator) else {
                continue;
            };
            if entry.role == Role::Group {
                if self
                    .assets
                    .get(id)
                    .is_some_and(|asset| asset.drawn_for == entry.members)
                {
                    continue;
                }
                // Every app is asked for, not only the four on the tile: the
                // unfolded group shows them all.
                for member in &entry.members {
                    let _ = self.icons.get(member, "");
                }
                let images: Vec<Option<&IconImage>> = entry
                    .members
                    .iter()
                    .take(4)
                    .map(|member| self.icons.peek(member, "").map(|visual| &visual.icon))
                    .collect();
                let icon = self
                    .gfx
                    .group_brush(
                        wanted,
                        &images,
                        entry.members.len(),
                        crate::scene::Theme::new(look).group_style(),
                    )
                    .inspect_err(|error| eprintln!("muelle: icono del grupo `{id}`: {error:#}"))
                    .ok()
                    .or_else(|| self.placeholder.clone());
                let names: Vec<String> = entry
                    .members
                    .iter()
                    .map(|member| {
                        self.icons
                            .peek(member, "")
                            .map_or_else(|| fallback_name(member), |visual| visual.name.clone())
                    })
                    .collect();
                let label_text = shorten(&names.join(", "), GROUP_LABEL_CHARS);
                let label = self
                    .gfx
                    .label_brush(&label_text, scale, light, edge)
                    .inspect_err(|error| eprintln!("muelle: etiqueta del grupo `{id}`: {error:#}"))
                    .ok();
                self.assets.insert(
                    id.clone(),
                    Asset {
                        icon,
                        label,
                        label_text,
                        drawn_for: entry.members.clone(),
                    },
                );
                continue;
            }
            let variant = if id == recycle_bin::PARSING_NAME {
                if self.bin_full {
                    recycle_bin::FULL
                } else {
                    recycle_bin::EMPTY
                }
            } else {
                ""
            };
            let visual = if id == START_ID || window_of(id).is_some() {
                None
            } else {
                self.icons.get(id, variant)
            };
            if self.assets.contains_key(id) {
                continue;
            }
            if let Some(hwnd) = window_of(id) {
                let title = shorten(&tracker::title(hwnd), WINDOW_TITLE_CHARS);
                let label = self.gfx.label_brush(&title, scale, light, edge).ok();
                self.assets.insert(
                    id.clone(),
                    Asset {
                        icon: None,
                        label,
                        label_text: title,
                        drawn_for: Vec::new(),
                    },
                );
                continue;
            }
            if id == START_ID {
                let icon = self.gfx.start_brush(wanted).ok();
                let label_text = text().start.to_owned();
                let label = self.gfx.label_brush(&label_text, scale, light, edge).ok();
                self.assets.insert(
                    id.clone(),
                    Asset {
                        icon,
                        label,
                        label_text,
                        drawn_for: Vec::new(),
                    },
                );
                continue;
            }
            // A missing icon should not prevent the rest of the dock from rendering.
            let icon = visual
                .and_then(|visual| {
                    let image = visual.unbadged.as_ref().unwrap_or(&visual.icon);
                    let side = wanted.min(image.width);
                    self.gfx
                        .icon_brush(image, side)
                        .inspect_err(|error| eprintln!("muelle: icono de `{id}`: {error:#}"))
                        .ok()
                })
                .or_else(|| self.placeholder.clone());
            let name = visual.map_or_else(|| fallback_name(id), |visual| visual.name.clone());
            let label = self
                .gfx
                .label_brush(&name, scale, light, edge)
                .inspect_err(|error| eprintln!("muelle: etiqueta de `{id}`: {error:#}"))
                .ok();
            self.assets.insert(
                id.clone(),
                Asset {
                    icon,
                    label,
                    label_text: name,
                    drawn_for: Vec::new(),
                },
            );
        }
        self.assets
            .retain(|id, _| entries.iter().any(|entry| entry.id.as_ref() == Some(id)));
        let windows = &self.windows;
        let explorer = explorer_id();
        // The apps in groups keep their icons: their group's tile and its
        // unfolded view draw them.
        self.icons.retain(|id| {
            id == explorer
                || entries.iter().any(|entry| {
                    entry.id.as_deref() == Some(id) || entry.members.iter().any(|app| app == id)
                })
                || windows.iter().any(|window| window.app_id == id)
        });
    }

    pub(super) fn assets_ready(&mut self) -> Result<()> {
        let loaded = self.icons.collect();
        if loaded.is_empty() {
            return Ok(());
        }
        for id in &loaded {
            self.assets.remove(id);
            self.names.remove(id);
        }
        // A group's tile and label show its apps' icons and names.
        let groups: Vec<String> = self
            .entries
            .iter()
            .filter(|entry| entry.members.iter().any(|app| loaded.contains(app)))
            .filter_map(|entry| entry.id.clone())
            .collect();
        for id in &groups {
            self.assets.remove(id);
        }
        if self.prune_duplicate_recent(std::time::Instant::now()) {
            super::preferences::save_settings(&self.roster, &self.config);
        }
        // Mirror scenes also retained the previous placeholder/brush. Their
        // entries can stay identical while an icon finishes loading.
        for mirror in &mut self.dock_mirrors {
            mirror.stage = None;
        }
        self.stage = None;
        self.refresh()?;
        self.update_menu_bar_app()
    }
}
