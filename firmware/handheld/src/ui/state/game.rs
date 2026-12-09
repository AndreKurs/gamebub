use std::{cell::RefCell, rc::Rc, time::Duration};

use super::super::slint::Backend;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{
    device::Device,
    ui::slint::{CoreSettingType, ScreenId},
    worker,
};

use super::UiState;

pub struct CoreSettingUiItem {
    pub id: u16,
    pub dip_switch: bool,
    pub label: SharedString,
    pub setting_type: CoreSettingType,
    pub value: u32,
    pub choices: Vec<SharedString>,
}

impl UiState {
    /// Set up the "Game" screen.
    pub(super) fn setup_game(&mut self, state: &'static RefCell<UiState>, _device: &mut Device) {
        let root = self.root.unwrap();
        let backend = root.global::<Backend>();

        backend.on_game_set_focused(move |focused| {
            worker::send(worker::Message::CoreFocusChanged(focused));
        });

        backend.on_game_reset(move || {
            worker::send(worker::Message::ResetCore);
        });

        backend.on_game_settings_load(move || {
            // Clear existing settings
            let state = state.borrow_mut();
            let root: crate::ui::slint::MainWindow = state.root.unwrap();
            let backend = root.global::<Backend>();
            backend.set_core_settings(ModelRc::default());
            backend.set_dip_switches(ModelRc::default());

            // Fetch new settings
            worker::send(worker::Message::CoreSettingsLoad);
        });
        backend.on_game_settings_set(move |id, value| {
            worker::send(worker::Message::CoreSettingChanged {
                id: id as u16,
                value: value as u32,
            });
        });

        backend.on_game_exit(move || {
            worker::send(worker::Message::ExitCore);
            // Give it a moment to start loading the boot bitstream (avoid screen flash)
            std::thread::sleep(Duration::from_millis(100));
            // Go back to the menu
            let (root, game_cartridge) = {
                let state = state.borrow_mut();
                (state.root.unwrap(), state.game_cartridge)
            };
            if game_cartridge {
                root.invoke_set_screen(ScreenId::MainMenu);
            } else {
                root.invoke_set_screen(ScreenId::Cores);
            }
        });
    }

    pub fn game_settings_list(&mut self, list: Vec<CoreSettingUiItem>) {
        let mut settings = Vec::new();
        let mut dip_switches = Vec::new();
        for item in list {
            let entry = crate::ui::slint::CoreSetting {
                id: item.id as i32,
                label: item.label,
                r#type: item.setting_type,
                value: item.value as i32,
                choices: ModelRc::from(Rc::new(VecModel::from(item.choices))),
            };
            if item.dip_switch {
                dip_switches.push(entry);
            } else {
                settings.push(entry);
            }
        }
        if !dip_switches.is_empty() {
            settings.push(crate::ui::slint::CoreSetting {
                label: "DIP Switches >".into(),
                r#type: CoreSettingType::Submenu,
                ..Default::default()
            });
        }

        let root = self.root.unwrap();
        let backend = root.global::<Backend>();
        backend.set_core_settings(ModelRc::from(Rc::new(VecModel::from(settings))));
        backend.set_dip_switches(ModelRc::from(Rc::new(VecModel::from(dip_switches))));
    }
}
