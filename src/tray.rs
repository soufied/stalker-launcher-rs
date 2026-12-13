#[derive(Debug, Clone, Copy)]
pub enum TrayCommand {
    RestoreWindow,
    LaunchGame,
    KillAll,
    QuitKeepRunning,
    QuitEverything,
}

#[cfg(not(windows))]
mod linux {
    use super::TrayCommand;
    use ksni::blocking::TrayMethods;
    use ksni::menu::{MenuItem, StandardItem};
    use ksni::{Icon, ToolTip, Tray};
    use std::sync::mpsc::Sender;

    pub struct LauncherTray {
        commands: Sender<TrayCommand>,
        active_process_count: usize,
        kill_enabled: bool,
    }

    impl Tray for LauncherTray {
        fn id(&self) -> String {
            "stalker-launcher-rs".to_string()
        }

        fn title(&self) -> String {
            "STALKER Launcher".to_string()
        }

        fn icon_name(&self) -> String {
            "applications-games".to_string()
        }

        fn icon_pixmap(&self) -> Vec<Icon> {
            Vec::new()
        }

        fn tool_tip(&self) -> ToolTip {
            let description = if self.active_process_count > 0 {
                format!("{} Zone process(es) active", self.active_process_count)
            } else {
                "No Zone process active".to_string()
            };

            ToolTip {
                title: "STALKER Launcher".to_string(),
                description,
                icon_name: String::new(),
                icon_pixmap: Vec::new(),
            }
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            let open_commands = self.commands.clone();
            let launch_commands = self.commands.clone();
            let kill_commands = self.commands.clone();
            let quit_keep_commands = self.commands.clone();
            let quit_all_commands = self.commands.clone();

            vec![
                StandardItem {
                    label: "Open Launcher".to_string(),
                    activate: Box::new(move |_| {
                        let _ = open_commands.send(TrayCommand::RestoreWindow);
                    }),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "Launch Game".to_string(),
                    activate: Box::new(move |_| {
                        let _ = launch_commands.send(TrayCommand::LaunchGame);
                    }),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: format!(
                        "Kill S.T.A.L.K.E.R. & MO2 ({} active)",
                        self.active_process_count
                    ),
                    enabled: self.kill_enabled,
                    activate: Box::new(move |_| {
                        let _ = kill_commands.send(TrayCommand::KillAll);
                    }),
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                StandardItem {
                    label: "Quit Launcher (Keep Game Running)".to_string(),
                    activate: Box::new(move |_| {
                        let _ = quit_keep_commands.send(TrayCommand::QuitKeepRunning);
                    }),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "Quit Everything".to_string(),
                    activate: Box::new(move |_| {
                        let _ = quit_all_commands.send(TrayCommand::QuitEverything);
                    }),
                    ..Default::default()
                }
                .into(),
            ]
        }
    }

    pub type TrayHandle = ksni::blocking::Handle<LauncherTray>;

    pub fn spawn(commands: Sender<TrayCommand>) -> Result<TrayHandle, ksni::Error> {
        let tray = LauncherTray {
            commands,
            active_process_count: 0,
            kill_enabled: false,
        };

        tray.spawn()
    }

    pub fn update_counts(handle: &TrayHandle, active_process_count: usize) {
        handle.update(|tray| {
            tray.active_process_count = active_process_count;
            tray.kill_enabled = active_process_count > 0;
        });
    }
}

#[cfg(not(windows))]
pub use linux::{spawn, update_counts, TrayHandle};

#[cfg(windows)]
mod native {
    use super::TrayCommand;
    use std::sync::mpsc::Sender;
    use std::thread;
    use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

    const ICON_SIZE: u32 = 32;

    pub struct TrayHandle {
        _icon: TrayIcon,
        kill: MenuItem,
    }

    pub fn spawn(commands: Sender<TrayCommand>) -> Result<TrayHandle, String> {
        let open = MenuItem::new("Open Launcher", true, None);
        let launch = MenuItem::new("Launch Game", true, None);
        let kill = MenuItem::new("Kill S.T.A.L.K.E.R. & MO2 (0 active)", false, None);
        let quit_keep = MenuItem::new("Quit Launcher (Keep Game Running)", true, None);
        let quit_all = MenuItem::new("Quit Everything", true, None);

        let menu = Menu::new();
        for item in [&open, &launch] {
            menu.append(item).map_err(|error| error.to_string())?;
        }
        menu.append(&kill).map_err(|error| error.to_string())?;
        menu.append(&PredefinedMenuItem::separator())
            .map_err(|error| error.to_string())?;
        menu.append(&quit_keep).map_err(|error| error.to_string())?;
        menu.append(&quit_all).map_err(|error| error.to_string())?;

        let open_id: MenuId = open.id().clone();
        let launch_id: MenuId = launch.id().clone();
        let kill_id: MenuId = kill.id().clone();
        let quit_keep_id: MenuId = quit_keep.id().clone();
        let quit_all_id: MenuId = quit_all.id().clone();

        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("STALKER Launcher")
            .with_icon(build_icon()?)
            .build()
            .map_err(|error| error.to_string())?;

        thread::spawn(move || {
            while let Ok(event) = MenuEvent::receiver().recv() {
                let command = if event.id == open_id {
                    TrayCommand::RestoreWindow
                } else if event.id == launch_id {
                    TrayCommand::LaunchGame
                } else if event.id == kill_id {
                    TrayCommand::KillAll
                } else if event.id == quit_keep_id {
                    TrayCommand::QuitKeepRunning
                } else if event.id == quit_all_id {
                    TrayCommand::QuitEverything
                } else {
                    continue;
                };
                if commands.send(command).is_err() {
                    break;
                }
            }
        });

        Ok(TrayHandle { _icon: tray, kill })
    }

    pub fn update_counts(handle: &TrayHandle, active_process_count: usize) {
        handle.kill.set_text(format!(
            "Kill S.T.A.L.K.E.R. & MO2 ({active_process_count} active)"
        ));
        handle.kill.set_enabled(active_process_count > 0);
    }

    fn build_icon() -> Result<Icon, String> {
        let rgba: Vec<u8> = (0..ICON_SIZE * ICON_SIZE)
            .flat_map(|_| [214u8, 154, 43, 255])
            .collect();
        Icon::from_rgba(rgba, ICON_SIZE, ICON_SIZE).map_err(|error| error.to_string())
    }
}

#[cfg(windows)]
pub use native::{spawn, update_counts, TrayHandle};
