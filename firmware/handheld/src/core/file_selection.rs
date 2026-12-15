use std::{
    collections::BTreeMap,
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
};

use crate::ui;

use super::{CoreManager, Stage, DIR_SDCARD};

/// Maximum number of files to show at once.
const FILE_LIST_MAX: usize = 512;
// Filenames stay in the ESP32 heap even though Slint renders only visible rows.
const FILE_LIST_MAX_NAME_BYTES: usize = 64 * 1024;
const ROM_FOLDERS_MAX_BYTES: u64 = 16 * 1024;

struct FileList {
    files: Vec<(String, bool)>,
    truncated: bool,
}

fn configured_rom_folder(root: &Path, core_id: &str) -> Option<PathBuf> {
    let file = File::open(root.join("rom-folders.json")).ok()?;
    if file.metadata().ok()?.len() > ROM_FOLDERS_MAX_BYTES {
        log::warn!("rom-folders.json exceeds {ROM_FOLDERS_MAX_BYTES} bytes");
        return None;
    }
    let folders: BTreeMap<String, String> =
        match serde_json::from_reader(BufReader::with_capacity(256, file)) {
            Ok(folders) => folders,
            Err(error) => {
                log::warn!("Invalid rom-folders.json: {error}");
                return None;
            }
        };
    let folder = folders.get(core_id)?;
    if !folder.split('/').all(|part| {
        !part.is_empty()
            && !part.ends_with([' ', '.'])
            && !part.contains(|c: char| c.is_control() || "\\:*?\"<>|".contains(c))
    }) {
        log::warn!("Invalid ROM folder {folder:?} for {core_id}");
        return None;
    }
    let path = root.join(folder);
    path.is_dir().then_some(path)
}

impl CoreManager {
    pub(super) fn next_file_select(&mut self) {
        let core = self.core_info.as_ref().unwrap();
        let index = loop {
            // Find the index of the next file to load.
            let index = match self.stage {
                Stage::LoadInit => 0,
                Stage::LoadSelectFile(i) => i + 1,
                _ => panic!(),
            };
            if index >= core.files.len() {
                log::info!("File selection complete");
                self.stage = Stage::LoadBitstream;
                self.finish_loading();
                return;
            }
            self.stage = Stage::LoadSelectFile(index);
            let file = &core.files[index];
            if !file.user_selected {
                continue;
            }
            if self.run_cartridge && (file.id == 0 || file.dependent_on_0) {
                // TODO: validate and make sure there's a file 0
                continue;
            }
            break index;
        };
        let file = &core.files[index];

        // Get the starting path for the file browser.
        let last_path = self
            .core_settings
            .as_ref()
            .and_then(|x| x.file_paths.iter().find(|(id, _)| *id == file.id))
            .map(|(_, path)| path.as_path());
        let last_dir = last_path.and_then(|p| p.parent());

        let root = Path::new(DIR_SDCARD);
        let (initial_path, initial_dir) = match (last_path, last_dir) {
            (Some(file), Some(parent)) if file.is_file() => (file, parent),
            (_, Some(parent)) if parent.is_dir() => (parent, parent),
            _ => (root, root),
        };
        let rom_folder = if file.id == 0 && initial_dir == root {
            configured_rom_folder(root, core.id.as_str())
        } else {
            None
        };
        let (initial_path, initial_dir) = rom_folder
            .as_deref()
            .map_or((initial_path, initial_dir), |folder| (folder, folder));

        ui::send(ui::Message::CoreFileSelectBegin {
            label: file.label.to_string(),
            path: initial_path.to_path_buf(),
        });
        self.send_core_file_list(initial_dir);
    }

    /// Called when a file has been selected for the core.
    /// This could be a file or a directory.
    pub fn handle_file_selected(&mut self, path: PathBuf) {
        let is_none = path.as_os_str().is_empty();
        if is_none || path.is_file() {
            log::info!("File selected: {}", path.display());
            let Stage::LoadSelectFile(file_index) = self.stage else {
                panic!()
            };

            // Update settings
            let settings = self.core_settings.as_mut().unwrap();
            let file_id = self.core_info.as_ref().unwrap().files[file_index].id;
            settings.file_paths.retain(|x| x.0 != file_id);

            if is_none {
                self.selected_files[file_index] = None;
            } else {
                settings.file_paths.push((file_id, path.clone()));
                self.selected_files[file_index] = Some(path);
            }

            self.next_file_select();
        } else if path.is_dir() {
            self.send_core_file_list(&path);
        }
    }

    /// Called if a file selection is cancelled.
    pub fn cancel_file_select(&mut self) {
        // TODO support multiple file select (go back to previous file)
        log::info!("File select cancelled");
        self.core_info = None;
        self.stage = Stage::Idle;
    }

    fn send_core_file_list(&self, path: &Path) {
        match self.list_core_files(path) {
            Ok(list) => {
                ui::send(ui::Message::CoreFileSelectList(list.files));
                if list.truncated {
                    ui::send(ui::Message::CoreFileSelectError(
                        "Directory listing limit reached:\nsome items will be hidden".into(),
                    ));
                }
            }
            Err(e) => {
                log::warn!("Error listing directory: {:?}", e);
                ui::send(ui::Message::CoreFileSelectList(Vec::new()));
                ui::send(ui::Message::CoreFileSelectError(format!(
                    "Error listing directory:\n{}",
                    e,
                )));
            }
        }
    }

    /// Get the list of eligible files for the file select menu at the given directory
    fn list_core_files(&self, path: &Path) -> std::io::Result<FileList> {
        // Assumes we're in a valid file selection stage.
        let file_index = match self.stage {
            Stage::LoadSelectFile(i) => i,
            _ => panic!(),
        };

        let file = &self.core_info.as_ref().unwrap().files[file_index];

        // Prepend . to extensions to make matching easier
        let extensions = file
            .extensions
            .iter()
            .map(|e| {
                let mut extension = arrayvec::ArrayString::<9>::new();
                extension.push('.');
                extension.push_str(e.as_str());
                extension
            })
            .collect::<arrayvec::ArrayVec<_, 4>>();

        let entries = path.read_dir()?.filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            if name.starts_with('.') {
                return None;
            }
            let kind = entry.file_type().ok()?;
            if kind.is_file() && !extensions.iter().any(|e| name.ends_with(e.as_str())) {
                return None;
            }
            Some((name, kind.is_dir()))
        });

        let mut files = Vec::new();
        let mut name_bytes = 0;
        let mut truncated = false;
        for (name, is_dir) in entries {
            if files.len() == FILE_LIST_MAX || name_bytes + name.len() > FILE_LIST_MAX_NAME_BYTES {
                truncated = true;
                break;
            }
            name_bytes += name.len();
            files.push((name, is_dir));
        }
        files.sort_unstable_by(|f1, f2| {
            f2.1.cmp(&f1.1)
                .then_with(|| natord::compare_ignore_case(&f1.0, &f2.0))
        });

        if file.optional {
            files.reserve_exact(1);
            files.insert(0, (String::new(), false));
        }
        Ok(FileList { files, truncated })
    }
}
