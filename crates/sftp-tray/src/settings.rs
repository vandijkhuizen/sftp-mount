//! Instellingenvenster: links de lijst met koppelingen, rechts de velden van
//! de gekozen koppeling. Pas bij Opslaan gaat de lijst naar de config.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use native_windows_gui as nwg;
use winfsp_mount::config::{MountConfig, normalize_drive};

use crate::app::App;
use crate::system;

/// Schijfletters om uit te kiezen. A t/m C laten we aan Windows.
const LETTERS: std::ops::RangeInclusive<u8> = b'D'..=b'Z';
/// Eerste keuze in de lijst: geen letter, alleen in de Verkenner.
const NO_LETTER: &str = "Geen: alleen in de Verkenner";

#[derive(Default)]
struct Controls {
    window: nwg::Window,
    list: nwg::ListBox<String>,
    add: nwg::Button,
    remove: nwg::Button,

    name_label: nwg::Label,
    name: nwg::TextInput,
    host_label: nwg::Label,
    host: nwg::TextInput,
    port_label: nwg::Label,
    port: nwg::TextInput,
    user_label: nwg::Label,
    user: nwg::TextInput,
    root_label: nwg::Label,
    root: nwg::TextInput,
    root_hint: nwg::Label,
    drive_label: nwg::Label,
    drive: nwg::ComboBox<String>,
    key_label: nwg::Label,
    key: nwg::TextInput,
    browse: nwg::Button,
    key_hint: nwg::Label,
    auto: nwg::CheckBox,

    status: nwg::Label,
    save: nwg::Button,
    close: nwg::Button,
    file_dialog: nwg::FileDialog,
}

pub struct Settings {
    c: Controls,
    app: Weak<App>,
    /// Werkkopie van de lijst; pas bij Opslaan naar de app.
    items: RefCell<Vec<MountConfig>>,
    current: Cell<Option<usize>>,
    handler: RefCell<Option<nwg::EventHandler>>,
}

impl Settings {
    pub fn build(app: Weak<App>) -> Result<Rc<Self>, nwg::NwgError> {
        let mut c = Controls::default();
        nwg::Window::builder()
            .flags(nwg::WindowFlags::WINDOW | nwg::WindowFlags::MINIMIZE_BOX)
            .size((660, 430))
            .center(true)
            .title("SFTP-schijven — instellingen")
            .build(&mut c.window)?;

        let w = &c.window;
        nwg::ListBox::builder()
            .position((12, 12))
            .size((190, 330))
            .parent(w)
            .build(&mut c.list)?;
        button(w, &mut c.add, "Nieuw", (12, 350), 92)?;
        button(w, &mut c.remove, "Verwijderen", (110, 350), 92)?;

        const LX: i32 = 220;
        const IX: i32 = 370;
        const IW: i32 = 270;
        let mut y = 14;
        let row = 34;
        label(w, &mut c.name_label, "Naam", (LX, y))?;
        input(w, &mut c.name, (IX, y), IW, "bijvoorbeeld Mac mini")?;
        y += row;
        label(w, &mut c.host_label, "Server (naam of IP)", (LX, y))?;
        input(w, &mut c.host, (IX, y), IW, "bijvoorbeeld 10.50.20.177")?;
        y += row;
        label(w, &mut c.port_label, "Poort", (LX, y))?;
        input(w, &mut c.port, (IX, y), 70, "22")?;
        y += row;
        label(w, &mut c.user_label, "Gebruikersnaam", (LX, y))?;
        input(w, &mut c.user, (IX, y), IW, "")?;
        y += row;
        label(w, &mut c.root_label, "Map op de server", (LX, y))?;
        input(w, &mut c.root, (IX, y), IW, "bijvoorbeeld ~/claude")?;
        y += 24;
        hint(
            w,
            &mut c.root_hint,
            "Leeg = thuismap. ~/ is vanaf je thuismap.",
            (IX, y),
            IW,
        )?;
        y += row - 6;
        label(w, &mut c.drive_label, "Schijfletter", (LX, y))?;
        nwg::ComboBox::builder()
            .position((IX, y))
            .size((IW, 300))
            .collection(
                std::iter::once(NO_LETTER.to_string())
                    .chain(LETTERS.map(|l| format!("{}:", l as char)))
                    .collect(),
            )
            .parent(w)
            .build(&mut c.drive)?;
        y += row;
        label(w, &mut c.key_label, "SSH-sleutel", (LX, y))?;
        input(w, &mut c.key, (IX, y), IW - 98, "standaard")?;
        button(w, &mut c.browse, "Bladeren...", (IX + IW - 92, y - 1), 92)?;
        y += 24;
        hint(
            w,
            &mut c.key_hint,
            "Leeg = id_ed25519, id_ecdsa of id_rsa in %USERPROFILE%\\.ssh",
            (IX, y),
            IW,
        )?;
        y += row - 4;
        nwg::CheckBox::builder()
            .text("Koppelen zodra de app start")
            .position((IX, y))
            .size((IW, 24))
            .parent(w)
            .build(&mut c.auto)?;

        nwg::Label::builder()
            .text("")
            .position((LX, 352))
            .size((420, 24))
            .parent(w)
            .build(&mut c.status)?;
        button(w, &mut c.save, "Opslaan", (440, 384), 100)?;
        button(w, &mut c.close, "Sluiten", (548, 384), 100)?;

        nwg::FileDialog::builder()
            .action(nwg::FileDialogAction::Open)
            .title("SSH-sleutel kiezen")
            .build(&mut c.file_dialog)?;

        let settings = Rc::new(Settings {
            c,
            app,
            items: RefCell::new(Vec::new()),
            current: Cell::new(None),
            handler: RefCell::new(None),
        });

        let weak = Rc::downgrade(&settings);
        let handler =
            nwg::full_bind_event_handler(&settings.c.window.handle, move |event, data, handle| {
                if let Some(s) = weak.upgrade() {
                    s.on_event(event, data, handle);
                }
            });
        *settings.handler.borrow_mut() = Some(handler);
        Ok(settings)
    }

    /// Toont het venster met een verse kopie van de koppelingen.
    pub fn show(&self, mounts: Vec<MountConfig>) {
        *self.items.borrow_mut() = mounts;
        self.current.set(None);
        if self.items.borrow().is_empty() {
            self.add_new();
        } else {
            self.refresh_list(Some(0));
            self.select(Some(0));
        }
        self.c.status.set_text("");
        self.c.window.set_visible(true);
        self.c.window.set_focus();
    }

    pub fn destroy(&self) {
        if let Some(handler) = self.handler.borrow_mut().take() {
            nwg::unbind_event_handler(&handler);
        }
        self.c.window.set_visible(false);
    }

    fn on_event(&self, event: nwg::Event, data: nwg::EventData, handle: nwg::ControlHandle) {
        match event {
            nwg::Event::OnWindowClose if handle == self.c.window.handle => {
                // Niet echt sluiten: verbergen, zodat het venster herbruikbaar is.
                if let nwg::EventData::OnWindowClose(close) = data {
                    close.close(false);
                }
                self.c.window.set_visible(false);
            }
            nwg::Event::OnListBoxSelect if handle == self.c.list.handle => {
                let selection = self.c.list.selection();
                if selection != self.current.get() {
                    self.store_form();
                    self.select(selection);
                }
            }
            nwg::Event::OnButtonClick => {
                if handle == self.c.add.handle {
                    self.store_form();
                    self.add_new();
                } else if handle == self.c.remove.handle {
                    self.remove_current();
                } else if handle == self.c.browse.handle {
                    self.browse_key();
                } else if handle == self.c.save.handle {
                    self.save();
                } else if handle == self.c.close.handle {
                    self.c.window.set_visible(false);
                }
            }
            _ => {}
        }
    }

    fn refresh_list(&self, selection: Option<usize>) {
        let names = self
            .items
            .borrow()
            .iter()
            .map(|m| {
                let name = if m.name.trim().is_empty() {
                    "(zonder naam)"
                } else {
                    m.name.trim()
                };
                match normalize_drive(&m.drive) {
                    Some(d) => format!("{name} ({d})"),
                    None => format!("{name} (Verkenner)"),
                }
            })
            .collect();
        self.c.list.set_collection(names);
        self.c.list.set_selection(selection);
    }

    /// Zet de gekozen koppeling in de velden.
    fn select(&self, index: Option<usize>) {
        self.current.set(index);
        let item = index.and_then(|i| self.items.borrow().get(i).cloned());
        let enabled = item.is_some();
        let m = item.unwrap_or_default();
        self.c.name.set_text(&m.name);
        self.c.host.set_text(&m.host);
        self.c.port.set_text(&m.port.to_string());
        self.c.user.set_text(&m.user);
        self.c.root.set_text(m.remote_root.as_deref().unwrap_or(""));
        self.c.key.set_text(
            &m.identity
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
        );
        self.c.auto.set_check_state(if m.auto_connect {
            nwg::CheckBoxState::Checked
        } else {
            nwg::CheckBoxState::Unchecked
        });
        let letter = normalize_drive(&m.drive)
            .and_then(|d| d.bytes().next())
            .filter(|l| LETTERS.contains(l))
            .map_or(0, |l| usize::from(l - LETTERS.start()) + 1);
        self.c.drive.set_selection(Some(letter));
        for input in [
            &self.c.name,
            &self.c.host,
            &self.c.port,
            &self.c.user,
            &self.c.root,
            &self.c.key,
        ] {
            input.set_enabled(enabled);
        }
        self.c.drive.set_enabled(enabled);
        self.c.auto.set_enabled(enabled);
        self.c.browse.set_enabled(enabled);
        self.c.remove.set_enabled(enabled);
    }

    /// Leest de velden terug in de werkkopie.
    fn store_form(&self) {
        let Some(index) = self.current.get() else {
            return;
        };
        {
            let mut items = self.items.borrow_mut();
            let Some(m) = items.get_mut(index) else {
                return;
            };
            m.name = self.c.name.text().trim().to_string();
            m.host = self.c.host.text().trim().to_string();
            m.port = self.c.port.text().trim().parse().unwrap_or(0);
            m.user = self.c.user.text().trim().to_string();
            let root = self.c.root.text().trim().to_string();
            m.remote_root = (!root.is_empty()).then_some(root);
            let key = self.c.key.text().trim().to_string();
            m.identity = (!key.is_empty()).then(|| key.into());
            m.drive = match self.c.drive.selection() {
                Some(0) | None => String::new(),
                Some(_) => self.c.drive.selection_string().unwrap_or_default(),
            };
            m.auto_connect = self.c.auto.check_state() == nwg::CheckBoxState::Checked;
        }
        self.refresh_list(Some(index));
    }

    fn add_new(&self) {
        let new = {
            let items = self.items.borrow();
            let template = items.first();
            // Standaard geen schijfletter: de koppeling staat dan in de
            // zijbalk van de Verkenner onder SFTP-schijven.
            MountConfig {
                name: format!("Koppeling {}", items.len() + 1),
                host: template.map(|t| t.host.clone()).unwrap_or_default(),
                user: template.map(|t| t.user.clone()).unwrap_or_default(),
                ..MountConfig::new()
            }
        };
        let index = {
            let mut items = self.items.borrow_mut();
            items.push(new);
            items.len() - 1
        };
        self.refresh_list(Some(index));
        self.select(Some(index));
        self.c.name.set_focus();
    }

    fn remove_current(&self) {
        let Some(index) = self.current.get() else {
            return;
        };
        let name = self.c.name.text();
        if !system::confirm_box(
            "Koppeling verwijderen",
            &format!("'{name}' uit de lijst halen? Dit wordt pas bewaard als je op Opslaan klikt."),
        ) {
            return;
        }
        let len = {
            let mut items = self.items.borrow_mut();
            if index < items.len() {
                items.remove(index);
            }
            items.len()
        };
        let next = if len == 0 {
            None
        } else {
            Some(index.min(len - 1))
        };
        self.current.set(None);
        self.refresh_list(next);
        self.select(next);
    }

    fn browse_key(&self) {
        if let Some(home) = std::env::var_os("USERPROFILE") {
            let ssh = std::path::Path::new(&home).join(".ssh");
            let _ = self
                .c
                .file_dialog
                .set_default_folder(&ssh.display().to_string());
        }
        if !self.c.file_dialog.run(Some(&self.c.window)) {
            return;
        }
        let Ok(path) = self.c.file_dialog.get_selected_item() else {
            return;
        };
        let path = path.to_string_lossy().to_string();
        if path.ends_with(".pub") {
            self.c
                .status
                .set_text("Kies de privésleutel, niet het .pub-bestand.");
            return;
        }
        self.c.key.set_text(&path);
    }

    fn save(&self) {
        self.store_form();
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let config = winfsp_mount::config::Config {
            mounts: self.items.borrow().clone(),
        };
        match app.apply_config(config) {
            Ok(message) => {
                *self.items.borrow_mut() = app.config.borrow().mounts.clone();
                self.refresh_list(self.current.get());
                self.c.status.set_text(&message);
            }
            Err(message) => {
                self.c.status.set_text(&message);
                system::error_box("Niet opgeslagen", &message);
            }
        }
    }
}

fn label(
    parent: &nwg::Window,
    out: &mut nwg::Label,
    text: &str,
    pos: (i32, i32),
) -> Result<(), nwg::NwgError> {
    nwg::Label::builder()
        .text(text)
        .position((pos.0, pos.1 + 3))
        .size((145, 22))
        .parent(parent)
        .build(out)
}

fn hint(
    parent: &nwg::Window,
    out: &mut nwg::Label,
    text: &str,
    pos: (i32, i32),
    width: i32,
) -> Result<(), nwg::NwgError> {
    nwg::Label::builder()
        .text(text)
        .position(pos)
        .size((width, 20))
        .parent(parent)
        .build(out)
}

fn input(
    parent: &nwg::Window,
    out: &mut nwg::TextInput,
    pos: (i32, i32),
    width: i32,
    placeholder: &str,
) -> Result<(), nwg::NwgError> {
    nwg::TextInput::builder()
        .position(pos)
        .size((width, 24))
        .placeholder_text(Some(placeholder))
        .parent(parent)
        .build(out)
}

fn button(
    parent: &nwg::Window,
    out: &mut nwg::Button,
    text: &str,
    pos: (i32, i32),
    width: i32,
) -> Result<(), nwg::NwgError> {
    nwg::Button::builder()
        .text(text)
        .position(pos)
        .size((width, 28))
        .parent(parent)
        .build(out)
}
