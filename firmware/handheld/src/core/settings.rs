use std::{collections::BTreeMap, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::{CoreManager, CoreSetting, CoreSettingListItem, CoreSettingType};
use crate::device::drivers::fpga;
use crate::device::Device;
use crate::ui::CoreSettingUiItem;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CoreSettings {
    /// A list of files and their most recently selected paths.
    pub file_paths: Vec<(u16, PathBuf)>,

    /// List of persisted settings.
    pub settings: Vec<(u16, u32)>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub presentation: Vec<(u16, u32)>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dip_switches: BTreeMap<String, Vec<(u16, u32)>>,
}

const SCALE: u16 = 0xfff0;
const FILTER: u16 = SCALE + 1;
const WIDE: u16 = SCALE + 2;
const SCANLINES: u16 = SCALE + 3;
const FPS: u16 = SCALE + 4;
const STYLE: u16 = SCALE + 5;

fn presentation_setting(
    id: u16,
    label: &str,
    mask: u32,
    default: u32,
    inner: CoreSettingType,
) -> CoreSetting {
    CoreSetting {
        id,
        label: label.into(),
        dip_switch: false,
        address: fpga::REG_CTRL_PRESENTATION,
        mask: !mask,
        default,
        inner,
    }
}

fn choices(items: &[(&str, u32)]) -> CoreSettingType {
    CoreSettingType::List {
        items: items
            .iter()
            .map(|&(label, value)| CoreSettingListItem {
                label: label.into(),
                value,
            })
            .collect(),
    }
}

fn legacy_presentation(label: &str) -> bool {
    matches!(
        label,
        "Pixel Scaling" | "Bilinear Filter" | "Show FPS" | "FPS overlay"
    )
}

impl CoreManager {
    pub(super) fn load_presentation(&mut self) {
        let capability = Device::lock().fpga.read_u32(fpga::REG_INFO_PRESENTATION);
        if !matches!(capability, Ok(fpga::PRESENTATION_V1)) {
            return;
        }
        let core = self.core_info.as_ref().unwrap();
        if core
            .settings
            .iter()
            .any(|setting| (SCALE..=STYLE).contains(&setting.id))
        {
            log::warn!("Core setting IDs overlap the presentation controls");
            return;
        }
        let settings = self.core_settings.as_ref().unwrap();
        let saved = |id| {
            settings
                .settings
                .iter()
                .find(|entry| entry.0 == id)
                .map(|entry| entry.1)
        };
        let legacy = |label: &str| core.settings.iter().find(|s| s.label.as_str() == label);
        let old_mode = legacy("Pixel Scaling")
            .and_then(|s| saved(s.id))
            .unwrap_or(0)
            & 7;
        let old_soft = legacy("Bilinear Filter")
            .and_then(|s| saved(s.id))
            .unwrap_or(0)
            != 0;
        let old_fps = legacy("Show FPS")
            .or_else(|| legacy("FPS overlay"))
            .and_then(|s| saved(s.id))
            .unwrap_or(0)
            != 0;
        let mut styles = vec![("Original", 0)];
        if let Some(CoreSetting {
            inner: CoreSettingType::List { items },
            ..
        }) = legacy("Pixel Scaling")
        {
            if items
                .iter()
                .any(|item| item.label.as_str().contains("Square Pixels"))
            {
                styles.push(("Square Pixels", 64));
            }
            if items
                .iter()
                .any(|item| item.label.as_str().contains("LCD Grid"))
            {
                styles.push(("LCD Grid", 128));
            }
            if items.iter().any(|item| item.label.as_str() == "LCD Warm") {
                styles.push(("LCD Warm", 192));
            }
        }
        let checkbox = |id, label, bit, on| {
            presentation_setting(
                id,
                label,
                bit,
                if on { bit } else { 0 },
                CoreSettingType::Checkbox { value: bit },
            )
        };
        let mut video = vec![
            presentation_setting(
                SCALE,
                "Pixel Scaling",
                259,
                256 + match old_mode {
                    0 => 0,
                    1 => 1,
                    _ => 2,
                },
                choices(&[
                    ("Integer Fit", 256),
                    ("Integer Crop", 257),
                    ("Bilinear", 258),
                ]),
            ),
            presentation_setting(
                FILTER,
                "Bilinear Filter",
                4,
                if old_soft { 4 } else { 0 },
                choices(&[("Sharp", 0), ("Soft", 4)]),
            ),
            checkbox(WIDE, "Widescreen", 8, matches!(old_mode, 3 | 6)),
            checkbox(
                SCANLINES,
                "Scanlines",
                16,
                matches!(old_mode, 5 | 6) && !styles.contains(&("LCD Grid", 128)),
            ),
            checkbox(FPS, "Show FPS", 32, old_fps),
        ];
        if styles.len() > 1 {
            let style = match old_mode {
                4 => 64,
                5 | 6 => 128,
                7 => 192,
                _ => 0,
            };
            let default = if styles.iter().any(|&(_, value)| value == style) {
                style
            } else {
                0
            };
            video.push(presentation_setting(
                STYLE,
                "Bilinear Style",
                192,
                default,
                choices(&styles),
            ));
        }

        // An older Lynx package can still enable the core's in-image FPS counter.
        if let Some(setting) = legacy("FPS overlay") {
            self.setting_send(setting, 0);
        }
        let settings = self.core_settings.as_mut().unwrap();
        let core = self.core_info.as_mut().unwrap();
        let mut values: Vec<_> = video
            .iter()
            .map(|setting| {
                let value = settings
                    .presentation
                    .iter()
                    .find(|entry| entry.0 == setting.id)
                    .map(|entry| entry.1)
                    .filter(|&value| setting.is_valid_value(value))
                    .unwrap_or(setting.default);
                (setting.id, value)
            })
            .collect();
        core.settings.retain(|s| {
            if legacy_presentation(s.label.as_str()) {
                settings.settings.retain(|entry| entry.0 != s.id);
                false
            } else {
                true
            }
        });
        values.append(&mut settings.settings);
        settings.settings = values;
        video.append(&mut core.settings);
        core.settings = video;
    }

    pub(super) fn load_dip_switches(&mut self) -> Result<(), super::CoreError> {
        let core = self.core_info.as_mut().unwrap();
        let Some(asset) = core.files.iter().position(|file| file.id == 0)
            .and_then(|index| self.selected_files[index].as_ref()) else {
            return Ok(());
        };
        let Some(descriptor) = core.load_dip_switches(asset).map_err(super::CoreError::Other)? else {
            return Ok(());
        };
        let settings = self.core_settings.as_mut().unwrap();
        let saved = settings.dip_switches.get(descriptor.profile.as_str());
        self.dip_switch_profile = Some((descriptor.profile.to_string(), core.settings.len()));
        settings.settings.extend(descriptor.settings.iter().map(|setting| {
            let value = saved.and_then(|values| values.iter().find(|entry| entry.0 == setting.id))
                .map(|entry| entry.1)
                .filter(|&value| setting.is_valid_value(value))
                .unwrap_or(setting.default);
            (setting.id, value)
        }));
        core.settings.extend(descriptor.settings);
        Ok(())
    }

    pub fn ui_load_settings(&self) {
        use super::CoreSettingType::*;
        let core = match self.core_info.as_ref() {
            Some(x) => x,
            None => return,
        };

        let list = core
            .settings
            .iter()
            .enumerate()
            .map(|(index, setting)| {
                let id = setting.id;

                // This is the underlying u32 value, which is not the same as the UI value.
                let value = self
                    .core_settings
                    .as_ref()
                    .and_then(|s| s.settings.iter().find(|s| s.0 == id))
                    .map(|(_, value)| *value)
                    .unwrap_or_default();
                let ui_value = match &setting.inner {
                    Action { .. } => 0,
                    Checkbox { .. } => (value != 0) as u32,
                    List { items } => items
                        .iter()
                        .position(|item| item.value == value)
                        .unwrap_or(0) as u32,
                };

                let choices = match &setting.inner {
                    List { items } => items.iter().map(|x| x.label.clone()).collect(),
                    _ => Vec::new(),
                };
                CoreSettingUiItem {
                    id,
                    dip_switch: setting.dip_switch || self.dip_switch_profile.as_ref()
                        .is_some_and(|(_, start)| index >= *start),
                    label: setting.label.clone(),
                    setting_type: match &setting.inner {
                        Action { .. } => crate::ui::slint::CoreSettingType::Action,
                        Checkbox { .. } => crate::ui::slint::CoreSettingType::Checkbox,
                        List { .. } => crate::ui::slint::CoreSettingType::List,
                    },
                    value: ui_value,
                    choices,
                }
            })
            .collect();
        crate::ui::send(crate::ui::Message::CoreSettingsList(list));
    }

    pub fn setting_changed(&mut self, id: u16, ui_value: u32) {
        use super::CoreSettingType::*;
        let core = match self.core_info.as_ref() {
            Some(x) => x,
            None => return,
        };
        let setting = match core.settings.iter().find(|x| x.id == id) {
            Some(x) => x,
            None => return,
        };

        // Save updated value in core settings.
        let value = match &setting.inner {
            Action { value } => *value,
            Checkbox { value } => {
                if ui_value != 0 {
                    *value
                } else {
                    0
                }
            }
            List { items } => items.get(ui_value as usize).map(|x| x.value).unwrap_or(0),
        };
        let list = &mut self.core_settings.as_mut().unwrap().settings;
        if let Some(entry) = list.iter_mut().find(|x| x.0 == id) {
            entry.1 = value;
        } else {
            list.push((id, value));
        }

        log::info!("Core setting {} => {}", setting.label, value);
        self.setting_send(setting, value);

        if setting.address != fpga::REG_CTRL_PRESENTATION {
            if let Some(core_handler) = self.core_handler.get_mut() {
                core_handler.on_setting_changed(id, value);
            }
        }
    }

    /// Send an updated setting to the FPGA.
    pub fn setting_send(&self, setting: &CoreSetting, value: u32) {
        let mut device = Device::lock();
        let base = if setting.mask != 0 {
            device.fpga.read_u32(setting.address).unwrap() & setting.mask
        } else {
            0
        };
        let _ = device.fpga.write_u32(setting.address, base | value);
    }
}
