//! Het systeemvak-icoon, zijn menu en het beheer van de koppelingen.
//!
//! Alles met vensters gebeurt op de UI-thread. Verbinden en ontkoppelen kan
//! seconden duren en gebeurt daarom op een eigen thread; die zet het
//! resultaat in `inbox` en wekt de UI-thread met een `Notice`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

use anyhow::Context;
use native_windows_gui as nwg;
use tokio::runtime::Runtime;
use winfsp_mount::config::{Config, MountConfig, normalize_drive};
use winfsp_mount::{MountError, Mounted};

use crate::icon::{self, Status};
use crate::settings::Settings;
use crate::system;

const TITLE: &str = "SFTP-schijven";

pub fn run() -> anyhow::Result<()> {
    // `--config <pad>`: ander configbestand, bijvoorbeeld om te testen.
    let mut args = std::env::args().skip(1);
    let mut config_path = Config::default_path();
    while let Some(arg) = args.next() {
        if arg == "--config" {
            config_path = args
                .next()
                .map(PathBuf::from)
                .context("na --config hoort een pad")?;
        }
    }
    init_logging(&config_path);
    // Zonder console is een panic anders onzichtbaar: de app is dan gewoon weg.
    std::panic::set_hook(Box::new(|info| {
        tracing::error!("onverwachte fout: {info}");
    }));
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        exe = %std::env::current_exe().unwrap_or_default().display(),
        "sftp-tray start"
    );

    if !system::claim_single_instance() {
        system::info_box(
            TITLE,
            "De app draait al. Je vindt hem in het systeemvak rechtsonder.",
        );
        return Ok(());
    }

    // Staat starten bij aanmelden nog op een oude kopie (bijvoorbeeld een losse
    // exe van vóór de installer), dan wijst het daarna naar deze exe.
    if system::autostart_enabled()
        && let Err(e) = system::set_autostart(true)
    {
        tracing::warn!("starten bij aanmelden bijwerken mislukt: {e:#}");
    }

    winfsp_mount::init_winfsp()?;
    nwg::init().context("Windows-vensters starten mislukt")?;
    // Zonder dit vergroot Windows het venster als bitmap en wordt het wazig.
    #[allow(deprecated)]
    unsafe {
        nwg::set_dpi_awareness()
    };
    let _ = nwg::Font::set_global_family("Segoe UI");

    let config = match Config::load(&config_path) {
        Ok(config) => config,
        Err(e) => {
            system::error_box(
                TITLE,
                &format!(
                    "{e:#}\n\nDe app start met een lege lijst. Pas de instellingen aan of herstel het bestand."
                ),
            );
            Config::default()
        }
    };

    let app = App::build(config_path, config)?;
    app.auto_connect();
    if app.config.borrow().mounts.is_empty() {
        app.open_settings();
    }
    nwg::dispatch_thread_events();
    tracing::info!("sftp-tray gestopt");
    Ok(())
}

fn init_logging(config_path: &std::path::Path) {
    let Some(dir) = config_path.parent() else {
        return;
    };
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join("sftp-tray.log");
    // Groter dan 5 MB: opnieuw beginnen.
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 5 * 1024 * 1024) {
        let _ = std::fs::remove_file(&path);
    }
    let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    else {
        return;
    };
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_ansi(false)
        .with_writer(Mutex::new(file))
        .try_init();
}

/// Toestand van één koppeling, op naam.
enum State {
    Connecting,
    Disconnecting,
    Mounted(Mounted),
    Failed(String),
}

/// Bericht van een werkthread naar de UI-thread.
enum Msg {
    Connected {
        name: String,
        accepted_new_key: bool,
        result: Result<Mounted, MountError>,
    },
    Disconnected {
        name: String,
    },
}

#[derive(Clone)]
enum Action {
    Toggle(String),
    Open(String),
    DisconnectAll,
    Settings,
    Autostart,
    Quit,
}

/// Het menu wordt bij elke klik opnieuw gebouwd, zodat het de actuele
/// toestand toont. De items moeten blijven bestaan tot de klik verwerkt is.
struct TrayMenu {
    menu: nwg::Menu,
    _submenus: Vec<nwg::Menu>,
    _separators: Vec<nwg::MenuSeparator>,
    items: Vec<(nwg::MenuItem, Action)>,
}

pub struct App {
    window: nwg::MessageWindow,
    tray: nwg::TrayNotification,
    notice: nwg::Notice,
    icons: HashMap<StatusKey, nwg::Icon>,
    menu: RefCell<Option<Rc<TrayMenu>>>,
    config_path: PathBuf,
    /// Map voor koppelingen zonder schijfletter.
    folder_base: PathBuf,
    pub config: RefCell<Config>,
    states: RefCell<HashMap<String, State>>,
    inbox: Arc<Mutex<Vec<Msg>>>,
    runtime: Runtime,
    settings: RefCell<Option<Rc<Settings>>>,
    handler: RefCell<Option<nwg::EventHandler>>,
    me: RefCell<Weak<App>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct StatusKey(u8);

impl From<Status> for StatusKey {
    fn from(s: Status) -> Self {
        StatusKey(s as u8)
    }
}

impl App {
    fn build(config_path: PathBuf, config: Config) -> anyhow::Result<Rc<Self>> {
        let mut window = nwg::MessageWindow::default();
        nwg::MessageWindow::builder().build(&mut window)?;

        let mut icons = HashMap::new();
        for status in [Status::Idle, Status::Busy, Status::Connected, Status::Error] {
            if let Some(icon) = icon::make(status) {
                icons.insert(status.into(), icon);
            }
        }

        let mut tray = nwg::TrayNotification::default();
        nwg::TrayNotification::builder()
            .parent(&window)
            .icon(icons.get(&Status::Idle.into()))
            .tip(Some(TITLE))
            .build(&mut tray)?;

        let mut notice = nwg::Notice::default();
        nwg::Notice::builder().parent(&window).build(&mut notice)?;

        let app = Rc::new(App {
            window,
            tray,
            notice,
            icons,
            menu: RefCell::new(None),
            config_path,
            folder_base: system::folder_base(),
            config: RefCell::new(config),
            states: RefCell::new(HashMap::new()),
            inbox: Arc::new(Mutex::new(Vec::new())),
            runtime: Runtime::new()?,
            settings: RefCell::new(None),
            handler: RefCell::new(None),
            me: RefCell::new(Weak::new()),
        });
        *app.me.borrow_mut() = Rc::downgrade(&app);

        let weak = Rc::downgrade(&app);
        let handler =
            nwg::full_bind_event_handler(&app.window.handle, move |event, _data, handle| {
                if let Some(app) = weak.upgrade() {
                    app.on_event(event, handle);
                }
            });
        *app.handler.borrow_mut() = Some(handler);
        app.sync_explorer_entry();
        app.refresh_tray();
        Ok(app)
    }

    fn on_event(&self, event: nwg::Event, handle: nwg::ControlHandle) {
        match event {
            nwg::Event::OnContextMenu
            | nwg::Event::OnMousePress(nwg::MousePressEvent::MousePressLeftUp)
                if handle == self.tray.handle =>
            {
                self.show_menu();
            }
            nwg::Event::OnNotice if handle == self.notice.handle => self.drain_inbox(),
            nwg::Event::OnMenuItemSelected => {
                let action = self.menu.borrow().as_ref().and_then(|m| {
                    m.items
                        .iter()
                        .find(|(item, _)| item.handle == handle)
                        .map(|(_, a)| a.clone())
                });
                if let Some(action) = action {
                    self.on_action(action);
                }
            }
            _ => {}
        }
    }

    fn on_action(&self, action: Action) {
        match action {
            Action::Toggle(name) => {
                let mounted = matches!(self.states.borrow().get(&name), Some(State::Mounted(_)));
                if mounted {
                    self.disconnect(&name);
                } else {
                    self.connect(&name, false);
                }
            }
            Action::Open(name) => {
                if let Some(m) = self.find(&name) {
                    system::open_in_explorer(&m.mount_point(&self.folder_base));
                }
            }
            Action::DisconnectAll => {
                let names: Vec<String> = self
                    .states
                    .borrow()
                    .iter()
                    .filter(|(_, s)| matches!(s, State::Mounted(_)))
                    .map(|(n, _)| n.clone())
                    .collect();
                for name in names {
                    self.disconnect(&name);
                }
            }
            Action::Settings => self.open_settings(),
            Action::Autostart => {
                let on = !system::autostart_enabled();
                if let Err(e) = system::set_autostart(on) {
                    system::error_box(TITLE, &format!("Instellen mislukt: {e:#}"));
                }
            }
            Action::Quit => self.quit(),
        }
    }

    fn find(&self, name: &str) -> Option<MountConfig> {
        self.config
            .borrow()
            .mounts
            .iter()
            .find(|m| m.name == name)
            .cloned()
    }

    fn auto_connect(&self) {
        let names: Vec<String> = self
            .config
            .borrow()
            .mounts
            .iter()
            .filter(|m| m.auto_connect)
            .map(|m| m.name.clone())
            .collect();
        for name in names {
            self.connect(&name, false);
        }
    }

    /// Start koppelen op een werkthread.
    fn connect(&self, name: &str, accept_new_key: bool) {
        let Some(mount) = self.find(name) else {
            return;
        };
        if let Err(e) = mount.validate() {
            system::error_box(TITLE, &e);
            return;
        }
        if matches!(
            self.states.borrow().get(name),
            Some(State::Connecting | State::Disconnecting | State::Mounted(_))
        ) {
            return;
        }
        let mount_point = mount.mount_point(&self.folder_base);
        if let Err(message) = self.prepare_mount_point(&mount, &mount_point) {
            self.fail(name, message);
            return;
        }

        let mut spec = mount.to_spec();
        spec.drive = Some(mount_point);
        spec.accept_new_host_key = accept_new_key;
        self.states
            .borrow_mut()
            .insert(name.to_string(), State::Connecting);
        self.refresh_tray();
        tracing::info!(%name, host = %spec.host, "koppelen");

        let rt = self.runtime.handle().clone();
        let inbox = self.inbox.clone();
        let sender = self.notice.sender();
        let name = name.to_string();
        std::thread::spawn(move || {
            let result = Mounted::start(&spec, &rt);
            inbox.lock().unwrap().push(Msg::Connected {
                name,
                accepted_new_key: accept_new_key,
                result,
            });
            sender.notice();
        });
    }

    /// Controleert of de schijfletter vrij is, of maakt ruimte voor de map.
    /// WinFsp maakt de map zelf aan en wil dat hij nog niet bestaat.
    fn prepare_mount_point(&self, mount: &MountConfig, mount_point: &str) -> Result<(), String> {
        if mount.has_drive() {
            if system::drive_in_use(mount_point) {
                return Err(format!(
                    "Schijfletter {mount_point} is al in gebruik. Kies een andere in de instellingen."
                ));
            }
            return Ok(());
        }
        std::fs::create_dir_all(&self.folder_base)
            .map_err(|e| format!("Map {} niet te maken: {e}", self.folder_base.display()))?;
        let path = std::path::Path::new(mount_point);
        if path.exists() {
            // Een lege map van een eerdere koppeling (bijvoorbeeld na een
            // crash) mag weg; een map met inhoud laten we staan.
            std::fs::remove_dir(path).map_err(|_| {
                format!(
                    "De map {mount_point} bestaat al en is niet leeg. Verplaats hem of kies een andere naam."
                )
            })?;
        }
        Ok(())
    }

    /// Zet "SFTP-schijven" in de zijbalk van de Verkenner als er minstens
    /// één koppeling zonder schijfletter is, en haalt hem anders weg.
    fn sync_explorer_entry(&self) {
        let wanted = self.config.borrow().mounts.iter().any(|m| !m.has_drive());
        if wanted {
            if let Err(e) = std::fs::create_dir_all(&self.folder_base) {
                tracing::warn!("map {} niet te maken: {e}", self.folder_base.display());
            }
            if let Err(e) = system::register_explorer_entry(&self.folder_base) {
                tracing::warn!("zijbalk Verkenner instellen mislukt: {e:#}");
            }
        } else if system::explorer_entry_registered() {
            system::unregister_explorer_entry();
        }
    }

    /// Start ontkoppelen op een werkthread. Dat kan even duren als de
    /// Verkenner nog bestanden open heeft.
    fn disconnect(&self, name: &str) {
        let mounted = {
            let mut states = self.states.borrow_mut();
            match states.remove(name) {
                Some(State::Mounted(m)) => {
                    states.insert(name.to_string(), State::Disconnecting);
                    m
                }
                Some(other) => {
                    states.insert(name.to_string(), other);
                    return;
                }
                None => return,
            }
        };
        self.refresh_tray();
        tracing::info!(%name, "ontkoppelen");
        let inbox = self.inbox.clone();
        let sender = self.notice.sender();
        let name = name.to_string();
        std::thread::spawn(move || {
            mounted.stop();
            inbox.lock().unwrap().push(Msg::Disconnected { name });
            sender.notice();
        });
    }

    fn fail(&self, name: &str, message: String) {
        tracing::warn!(%name, "{message}");
        self.states
            .borrow_mut()
            .insert(name.to_string(), State::Failed(message.clone()));
        self.refresh_tray();
        self.tray.show(
            &message,
            Some(&format!("{name}: niet gekoppeld")),
            Some(nwg::TrayNotificationFlags::ERROR_ICON),
            None,
        );
    }

    fn drain_inbox(&self) {
        let messages: Vec<Msg> = std::mem::take(&mut *self.inbox.lock().unwrap());
        for msg in messages {
            match msg {
                Msg::Connected {
                    name,
                    accepted_new_key,
                    result,
                } => self.on_connected(name, accepted_new_key, result),
                Msg::Disconnected { name } => {
                    self.states.borrow_mut().remove(&name);
                    tracing::info!(%name, "ontkoppeld");
                    self.refresh_tray();
                }
            }
        }
    }

    fn on_connected(&self, name: String, accepted: bool, result: Result<Mounted, MountError>) {
        match result {
            Ok(mounted) => {
                let place = self.find(&name).map(|m| self.place(&m)).unwrap_or_default();
                tracing::info!(%name, %place, root = %mounted.root, "gekoppeld");
                let text = format!("Staat in {place} ({})", mounted.root);
                self.states
                    .borrow_mut()
                    .insert(name.clone(), State::Mounted(mounted));
                self.refresh_tray();
                self.tray.show(
                    &text,
                    Some(&name),
                    Some(nwg::TrayNotificationFlags::INFO_ICON),
                    None,
                );
            }
            Err(MountError::Connect(sftp_core::Error::UnknownHostKey { host, fingerprint }))
                if !accepted =>
            {
                // Eerst de toestand opruimen: het dialoogvenster is modaal en
                // ondertussen kunnen er andere meldingen binnenkomen.
                self.states.borrow_mut().remove(&name);
                self.refresh_tray();
                let question = format!(
                    "De server {host} is nog onbekend op deze computer.\n\n\
                     Vingerafdruk van de hostsleutel:\n{fingerprint}\n\n\
                     Klopt deze met de server? Controleer dat op de server met\n\
                     ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub\n\n\
                     Kies Ja om de sleutel op te slaan en te koppelen."
                );
                if system::confirm_box(&format!("{name}: hostsleutel controleren"), &question) {
                    self.connect(&name, true);
                } else {
                    self.fail(&name, "Hostsleutel niet bevestigd.".into());
                }
            }
            Err(e) => self.fail(&name, e.to_string()),
        }
    }

    fn status(&self) -> Status {
        let states = self.states.borrow();
        if states
            .values()
            .any(|s| matches!(s, State::Connecting | State::Disconnecting))
        {
            Status::Busy
        } else if states.values().any(|s| matches!(s, State::Mounted(_))) {
            Status::Connected
        } else if states.values().any(|s| matches!(s, State::Failed(_))) {
            Status::Error
        } else {
            Status::Idle
        }
    }

    fn refresh_tray(&self) {
        if let Some(icon) = self.icons.get(&self.status().into()) {
            self.tray.set_icon(icon);
        }
        let mut tip = TITLE.to_string();
        for m in &self.config.borrow().mounts {
            let state = match self.states.borrow().get(&m.name) {
                Some(State::Mounted(_)) => "gekoppeld",
                Some(State::Connecting) => "koppelen...",
                Some(State::Disconnecting) => "ontkoppelen...",
                Some(State::Failed(_)) => "fout",
                None => "niet gekoppeld",
            };
            tip.push_str(&format!("\n{} ({}): {state}", m.name, self.place(m)));
        }
        // Windows kapt de tooltip af op 127 tekens.
        let tip: String = tip.chars().take(127).collect();
        self.tray.set_tip(&tip);
    }

    /// Korte plaatsaanduiding voor het menu: `M:` of `Verkenner`.
    fn place(&self, m: &MountConfig) -> String {
        normalize_drive(&m.drive).unwrap_or_else(|| system::EXPLORER_NAME.to_string())
    }

    fn show_menu(&self) {
        let menu = match self.build_menu() {
            Ok(menu) => Rc::new(menu),
            Err(e) => {
                tracing::error!("menu bouwen mislukt: {e}");
                return;
            }
        };
        // Het oude menu pas hier vervangen: zijn klik is dan al verwerkt.
        *self.menu.borrow_mut() = Some(menu.clone());
        let (x, y) = nwg::GlobalCursor::position();
        menu.menu.popup(x, y);
    }

    fn build_menu(&self) -> Result<TrayMenu, nwg::NwgError> {
        let mut out = TrayMenu {
            menu: nwg::Menu::default(),
            _submenus: Vec::new(),
            _separators: Vec::new(),
            items: Vec::new(),
        };
        nwg::Menu::builder()
            .popup(true)
            .parent(&self.window)
            .build(&mut out.menu)?;

        let mounts = self.config.borrow().mounts.clone();
        if mounts.is_empty() {
            let mut item = nwg::MenuItem::default();
            nwg::MenuItem::builder()
                .text("Nog geen koppelingen")
                .disabled(true)
                .parent(&out.menu)
                .build(&mut item)?;
            out.items.push((item, Action::Settings));
        }

        for m in &mounts {
            let states = self.states.borrow();
            let state = states.get(&m.name);
            let (label, toggle, toggle_enabled, mounted) = match state {
                Some(State::Mounted(_)) => ("gekoppeld", "Ontkoppelen", true, true),
                Some(State::Connecting) => ("koppelen...", "Koppelen", false, false),
                Some(State::Disconnecting) => ("ontkoppelen...", "Ontkoppelen", false, false),
                Some(State::Failed(_)) => ("fout", "Opnieuw koppelen", true, false),
                None => ("niet gekoppeld", "Koppelen", true, false),
            };
            let error = match state {
                Some(State::Failed(e)) => Some(e.clone()),
                _ => None,
            };
            drop(states);

            let mut sub = nwg::Menu::default();
            nwg::Menu::builder()
                .text(&format!("{} ({})  —  {label}", m.name, self.place(m)))
                .parent(&out.menu)
                .build(&mut sub)?;

            let mut item = nwg::MenuItem::default();
            nwg::MenuItem::builder()
                .text(toggle)
                .disabled(!toggle_enabled)
                .parent(&sub)
                .build(&mut item)?;
            out.items.push((item, Action::Toggle(m.name.clone())));

            let mut item = nwg::MenuItem::default();
            nwg::MenuItem::builder()
                .text("Openen in Verkenner")
                .disabled(!mounted)
                .parent(&sub)
                .build(&mut item)?;
            out.items.push((item, Action::Open(m.name.clone())));

            if let Some(error) = error {
                let mut sep = nwg::MenuSeparator::default();
                nwg::MenuSeparator::builder().parent(&sub).build(&mut sep)?;
                out._separators.push(sep);
                let short: String = error.chars().take(120).collect();
                let mut item = nwg::MenuItem::default();
                nwg::MenuItem::builder()
                    .text(&format!("Fout: {short}"))
                    .disabled(true)
                    .parent(&sub)
                    .build(&mut item)?;
                out.items.push((item, Action::Settings));
            }
            out._submenus.push(sub);
        }

        let mut sep = nwg::MenuSeparator::default();
        nwg::MenuSeparator::builder()
            .parent(&out.menu)
            .build(&mut sep)?;
        out._separators.push(sep);

        let any_mounted = self
            .states
            .borrow()
            .values()
            .any(|s| matches!(s, State::Mounted(_)));
        for (text, action, disabled, check) in [
            (
                "Alles ontkoppelen",
                Action::DisconnectAll,
                !any_mounted,
                false,
            ),
            ("Instellingen...", Action::Settings, false, false),
            (
                "Starten bij aanmelden",
                Action::Autostart,
                false,
                system::autostart_enabled(),
            ),
        ] {
            let mut item = nwg::MenuItem::default();
            nwg::MenuItem::builder()
                .text(text)
                .disabled(disabled)
                .check(check)
                .parent(&out.menu)
                .build(&mut item)?;
            out.items.push((item, action));
        }

        let mut sep = nwg::MenuSeparator::default();
        nwg::MenuSeparator::builder()
            .parent(&out.menu)
            .build(&mut sep)?;
        out._separators.push(sep);

        let mut item = nwg::MenuItem::default();
        nwg::MenuItem::builder()
            .text("Afsluiten")
            .parent(&out.menu)
            .build(&mut item)?;
        out.items.push((item, Action::Quit));
        Ok(out)
    }

    pub fn open_settings(&self) {
        let existing = self.settings.borrow().clone();
        let settings = match existing {
            Some(s) => s,
            None => match Settings::build(self.me.borrow().clone()) {
                Ok(s) => {
                    *self.settings.borrow_mut() = Some(s.clone());
                    s
                }
                Err(e) => {
                    system::error_box(TITLE, &format!("Instellingenvenster openen mislukt: {e}"));
                    return;
                }
            },
        };
        let mounts = self.config.borrow().mounts.clone();
        settings.show(mounts);
    }

    /// Slaat een nieuwe lijst koppelingen op. Koppelingen die verdwenen zijn,
    /// worden ontkoppeld. Geeft een foutmelding in gewone taal.
    pub fn apply_config(&self, mut config: Config) -> Result<String, String> {
        for m in &mut config.mounts {
            m.name = m.name.trim().to_string();
            m.host = m.host.trim().to_string();
            m.user = m.user.trim().to_string();
            if let Some(d) = normalize_drive(&m.drive) {
                m.drive = d;
            }
        }
        config.validate()?;
        config
            .save(&self.config_path)
            .map_err(|e| format!("Opslaan mislukt: {e:#}"))?;
        tracing::info!(path = %self.config_path.display(), mounts = config.mounts.len(), "config opgeslagen");

        let old = std::mem::replace(&mut *self.config.borrow_mut(), config);
        let mut gone = Vec::new();
        let mut changed = Vec::new();
        for (name, state) in self.states.borrow().iter() {
            let new = self
                .config
                .borrow()
                .mounts
                .iter()
                .find(|m| &m.name == name)
                .cloned();
            let before = old.mounts.iter().find(|m| &m.name == name);
            match (new, state) {
                (None, State::Mounted(_)) => gone.push(name.clone()),
                (Some(n), State::Mounted(_)) if Some(&n) != before => changed.push(name.clone()),
                _ => {}
            }
        }
        // Foutmeldingen van verdwenen koppelingen opruimen.
        self.states.borrow_mut().retain(|name, s| {
            !matches!(s, State::Failed(_))
                || self.config.borrow().mounts.iter().any(|m| &m.name == name)
        });
        for name in &gone {
            self.disconnect(name);
        }
        self.sync_explorer_entry();
        self.refresh_tray();

        Ok(if changed.is_empty() {
            "Opgeslagen.".to_string()
        } else {
            format!(
                "Opgeslagen. Ontkoppel en koppel {} opnieuw om de wijziging te gebruiken.",
                changed.join(", ")
            )
        })
    }

    /// Ontkoppelt alles en stopt de app.
    fn quit(&self) {
        let busy = self
            .states
            .borrow()
            .values()
            .any(|s| matches!(s, State::Connecting | State::Disconnecting));
        if busy
            && !system::confirm_box(
                TITLE,
                "Er wordt nog een schijf gekoppeld of ontkoppeld. Toch afsluiten?",
            )
        {
            return;
        }
        let states: Vec<(String, State)> = self.states.borrow_mut().drain().collect();
        for (name, state) in states {
            if let State::Mounted(m) = state {
                tracing::info!(%name, "ontkoppelen bij afsluiten");
                m.stop();
            }
        }
        if let Some(settings) = self.settings.borrow_mut().take() {
            settings.destroy();
        }
        self.tray.set_visibility(false);
        // De handler niet hier losmaken: we zitten er nog in.
        nwg::stop_thread_dispatch();
    }
}
