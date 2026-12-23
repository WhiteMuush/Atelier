//! The containers tab, for Docker or Podman: the services and images the project describes,
//! started or not, then the other containers and images of the computer.

use gpui::{Anchor, AnyElement, Context, SharedString, Window};
use ui::{ContextMenu, Disclosure, PopoverMenu, Tooltip, prelude::*};

use crate::{
    DashboardPanel,
    actions::{menu_button, panel_entry, terminal_entry},
    ansible::shell_line,
    container_files::ComposeFile,
    docker::{self, Image},
    form::Field,
    message, namespace_heading,
    probes::{self, Container, Probe, shell_quote},
    row,
};

/// Local containers and images have no production guard, but removing still asks.
const LOCAL: &str = "local";

impl DashboardPanel {
    pub(crate) fn render_docker(
        &self,
        probe: &Probe<probes::Docker>,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, Vec<AnyElement>) {
        let docker = match probe {
            None => return (Vec::new(), Vec::new()),
            Some(Err(error)) => return (Vec::new(), vec![message(error.clone())]),
            Some(Ok(docker)) => docker,
        };
        let engine = docker.engine;
        let mut header_actions = Vec::new();
        if let Some(image) = self.render_image_menu(engine, cx) {
            header_actions.push(image);
        }

        let mut rows = Vec::new();
        if docker.compose && !docker.compose_installed {
            rows.push(message(
                "Install podman-compose to start the services: Podman needs it".into(),
            ));
        }
        for (index, file) in docker.files.composes.iter().enumerate() {
            rows.extend(self.render_compose(engine, index, file, &docker.containers, cx));
        }
        rows.extend(self.render_image_files(docker, cx));
        if !docker.compose && !docker.containers.is_empty() {
            rows.push(namespace_heading("Running on this computer".into()));
            rows.extend(
                docker
                    .containers
                    .iter()
                    .map(|container| self.render_container(engine, container, cx)),
            );
        }
        if !docker.others.is_empty() {
            rows.push(namespace_heading(
                if docker.compose {
                    "Outside this project"
                } else {
                    "Stopped on this computer"
                }
                .into(),
            ));
            rows.extend(
                docker
                    .others
                    .iter()
                    .map(|container| self.render_container(engine, container, cx)),
            );
        }
        rows.extend(self.render_images(engine, &docker.images, cx));
        (header_actions, rows)
    }

    fn render_compose(
        &self,
        engine: &'static str,
        index: usize,
        file: &ComposeFile,
        containers: &[Container],
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let containers: Vec<Container> = containers
            .iter()
            .filter(|container| container.compose_project() == Some(file.project.as_str()))
            .cloned()
            .collect();
        let (summary, healthy) = docker::compose_summary(&containers);
        let color = if containers.is_empty() {
            Color::Muted
        } else if healthy {
            Color::Success
        } else {
            Color::Warning
        };
        let up = self.command_button(
            format!("compose-up-{index}"),
            IconName::PlayOutlined,
            "Up (detached)",
            engine,
            file.args(&["up", "--detach"]),
            cx,
        );
        let panel = cx.weak_entity();
        let menu_file = file.clone();
        let menu = PopoverMenu::new(SharedString::from(format!("compose-menu-{index}")))
            .trigger_with_tooltip(
                menu_button(format!("compose-menu-trigger-{index}")),
                Tooltip::text("Actions"),
            )
            .anchor(Anchor::TopRight)
            .menu(move |window, cx| {
                let panel = panel.clone();
                let file = menu_file.clone();
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    let menu = terminal_entry(
                        menu,
                        &panel,
                        "Follow logs",
                        shell_line(engine, &file.args(&["logs", "--follow", "--tail", "200"])),
                    );
                    let menu = terminal_entry(
                        menu,
                        &panel,
                        "Up and rebuild",
                        shell_line(engine, &file.args(&["up", "--detach", "--build"])),
                    );
                    panel_entry(menu, &panel, "Down…", move |panel, window, cx| {
                        let args = file.args(&["down"]);
                        panel.confirm_then(
                            LOCAL,
                            "Stop and remove the compose containers?",
                            format!("{engine} {}", args.join(" ")),
                            move |panel, _, cx| panel.run_command("compose down", engine, args, cx),
                            window,
                            cx,
                        );
                    })
                }))
            });
        let mut rows = vec![
            namespace_heading(file.path.display().to_string().into()),
            row(
                format!("compose-{index}"),
                Some(color),
                file.project.clone(),
                summary,
            )
            .end_slot(h_flex().child(up).child(menu))
            .into_any_element(),
        ];
        for service in &file.services {
            let mut running = containers
                .iter()
                .filter(|container| container.compose_service() == Some(service.name.as_str()))
                .peekable();
            if running.peek().is_none() {
                let mut detail = vec!["not started".to_string()];
                detail.push(match &service.image {
                    Some(image) => image.clone(),
                    None => "built from the project".to_string(),
                });
                detail.extend(service.ports.iter().map(|port| format!("port {port}")));
                let start = self.command_button(
                    format!("compose-start-{index}-{}", service.name),
                    IconName::PlayOutlined,
                    "Start this service",
                    engine,
                    file.args(&["up", "--detach", &service.name]),
                    cx,
                );
                rows.push(
                    row(
                        format!("compose-service-{index}-{}", service.name),
                        Some(Color::Muted),
                        service.name.clone(),
                        detail.join(" · "),
                    )
                    .end_slot_on_hover(start)
                    .into_any_element(),
                );
            }
            rows.extend(running.map(|container| self.render_container(engine, container, cx)));
        }
        rows
    }

    /// The images the project builds: whether each one exists, and how to build it.
    fn render_image_files(
        &self,
        docker: &probes::Docker,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if docker.files.images.is_empty() {
            return Vec::new();
        }
        let engine = docker.engine;
        let mut rows = vec![namespace_heading("Images of the project".into())];
        for (index, file) in docker.files.images.iter().enumerate() {
            let built = docker
                .images
                .iter()
                .flatten()
                .find(|image| file.is_built_as(&image.reference));
            let state = match built {
                Some(image) => format!("{} · {}", image.created, image.size),
                None => "not built".to_string(),
            };
            let command = shell_line(engine, &file.build_args());
            let tooltip = command.clone();
            let build = IconButton::new(("image-build", index), IconName::ToolHammer)
                .icon_size(IconSize::Small)
                .icon_color(Color::Muted)
                .tooltip(Tooltip::text(tooltip))
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.run_in_terminal(command.clone(), window, cx)
                }));
            rows.push(
                row(
                    format!("image-file-{index}"),
                    Some(if built.is_some() {
                        Color::Success
                    } else {
                        Color::Muted
                    }),
                    file.name.clone(),
                    format!("{state} · {}", file.path.display()),
                )
                .end_slot_on_hover(build)
                .into_any_element(),
            );
        }
        rows
    }

    fn render_container(
        &self,
        engine: &'static str,
        container: &Container,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = container.name.clone();
        let running = container.is_running();
        let primary = if running {
            self.command_button(
                format!("container-stop-{name}"),
                IconName::Stop,
                "Stop",
                engine,
                docker::container_args("stop", container),
                cx,
            )
        } else {
            self.command_button(
                format!("container-start-{name}"),
                IconName::PlayOutlined,
                "Start",
                engine,
                docker::container_args("start", container),
                cx,
            )
        };
        let panel = cx.weak_entity();
        let menu_container = container.clone();
        let menu = PopoverMenu::new(SharedString::from(format!("container-menu-{name}")))
            .trigger_with_tooltip(
                menu_button(format!("container-menu-trigger-{name}")),
                Tooltip::text("Actions"),
            )
            .anchor(Anchor::TopRight)
            .menu(move |window, cx| {
                let panel = panel.clone();
                let container = menu_container.clone();
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    let quoted = shell_quote(&container.name);
                    let mut menu = terminal_entry(
                        menu,
                        &panel,
                        "Follow logs",
                        format!("{engine} logs --follow --tail 200 {quoted}"),
                    );
                    if container.is_running() {
                        menu = terminal_entry(
                            menu,
                            &panel,
                            "Shell",
                            format!("{engine} exec -it {quoted} sh"),
                        );
                        let restart = docker::container_args("restart", &container);
                        menu = panel_entry(menu, &panel, "Restart", move |panel, _, cx| {
                            panel.run_command(
                                format!("{engine} restart"),
                                engine,
                                restart.clone(),
                                cx,
                            )
                        });
                    }
                    menu = menu.separator();
                    let container = container.clone();
                    panel_entry(menu, &panel, "Remove…", move |panel, window, cx| {
                        let args = docker::remove_args(&container);
                        panel.confirm_then(
                            LOCAL,
                            if container.is_running() {
                                "Stop and remove this container?"
                            } else {
                                "Remove this container?"
                            },
                            format!("{engine} {}", args.join(" ")),
                            move |panel, _, cx| {
                                panel.run_command(format!("{engine} rm"), engine, args, cx)
                            },
                            window,
                            cx,
                        );
                    })
                }))
            });
        row(
            format!("container-{name}"),
            Some(if running {
                Color::Success
            } else {
                Color::Muted
            }),
            name,
            format!("{} · {}", container.status, container.image),
        )
        .end_slot_on_hover(h_flex().child(primary).child(menu))
        .into_any_element()
    }

    fn render_images(
        &self,
        engine: &'static str,
        images: &Result<Vec<Image>, SharedString>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let count = match images {
            Ok(images) => images.len().to_string(),
            Err(_) => "error".into(),
        };
        let open = self.images_open;
        let panel = cx.weak_entity();
        let header_menu = PopoverMenu::new("images-menu")
            .trigger_with_tooltip(
                menu_button("images-menu-trigger".into()),
                Tooltip::text("Image actions"),
            )
            .anchor(Anchor::TopRight)
            .menu(move |window, cx| {
                let panel = panel.clone();
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    let menu = panel_entry(menu, &panel, "Pull…", move |panel, window, cx| {
                        panel.open_pull_image_form(engine, window, cx)
                    });
                    panel_entry(
                        menu,
                        &panel,
                        "Prune dangling…",
                        move |panel, window, cx| {
                            let args = docker::prune_args();
                            panel.confirm_then(
                                LOCAL,
                                "Remove every dangling image?",
                                format!("{engine} {}", args.join(" ")),
                                move |panel, _, cx| {
                                    panel.run_command(
                                        format!("{engine} image prune"),
                                        engine,
                                        args,
                                        cx,
                                    )
                                },
                                window,
                                cx,
                            );
                        },
                    )
                }))
            });
        let mut rows =
            vec![
                h_flex()
                    .id("images-heading")
                    .px_2()
                    .pt_1()
                    .gap_1()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(Disclosure::new("images-disclosure", open).on_click(
                                cx.listener(|panel, _, _, cx| {
                                    panel.images_open = !panel.images_open;
                                    cx.notify();
                                }),
                            ))
                            .child(
                                Label::new(format!("Images ({count})"))
                                    .size(LabelSize::XSmall)
                                    .color(Color::Muted),
                            ),
                    )
                    .child(header_menu)
                    .into_any_element(),
            ];
        if !open {
            return rows;
        }
        let images = match images {
            Err(error) => {
                rows.push(message(error.clone()));
                return rows;
            }
            Ok(images) if images.is_empty() => {
                rows.push(message("No images".into()));
                return rows;
            }
            Ok(images) => images,
        };
        for (index, image) in images.iter().enumerate() {
            let panel = cx.weak_entity();
            let menu_image = image.clone();
            let menu = PopoverMenu::new(SharedString::from(format!("image-menu-{index}")))
                .trigger_with_tooltip(
                    menu_button(format!("image-menu-trigger-{index}")),
                    Tooltip::text("Actions"),
                )
                .anchor(Anchor::TopRight)
                .menu(move |window, cx| {
                    let panel = panel.clone();
                    let image = menu_image.clone();
                    Some(ContextMenu::build(window, cx, move |menu, _, _| {
                        let image = image.clone();
                        panel_entry(menu, &panel, "Remove image…", move |panel, window, cx| {
                            let args = docker::rmi_args(&image);
                            panel.confirm_then(
                                LOCAL,
                                "Remove this image?",
                                format!("{engine} {}", args.join(" ")),
                                move |panel, _, cx| {
                                    panel.run_command(format!("{engine} rmi"), engine, args, cx)
                                },
                                window,
                                cx,
                            );
                        })
                    }))
                });
            rows.push(
                row(
                    format!("image-{index}"),
                    None,
                    image.reference.clone(),
                    format!("{} · {}", image.size, image.created),
                )
                .end_slot_on_hover(menu)
                .into_any_element(),
            );
        }
        rows
    }

    fn open_pull_image_form(
        &mut self,
        engine: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_form(
            "Pull an image",
            vec![Field {
                label: "Image (repository:tag)".into(),
                value: String::new(),
            }],
            move |values| match docker::pull_args(&values[0]) {
                Ok(args) => format!("{engine} {}", args.join(" ")),
                Err(error) => format!("{error:#}"),
            },
            None,
            "Pull",
            move |panel, values, _, cx| match docker::pull_args(&values[0]) {
                Ok(args) => panel.run_command(format!("{engine} pull"), engine, args, cx),
                Err(error) => {
                    panel.action_error = Some(format!("{error:#}").into());
                    cx.notify();
                }
            },
            window,
            cx,
        );
    }
}
