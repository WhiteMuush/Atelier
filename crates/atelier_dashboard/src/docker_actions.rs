//! The Docker/Podman tab: containers with their menu, the compose project, and images.

use gpui::{Anchor, AnyElement, Context, SharedString, Window};
use ui::{ContextMenu, Disclosure, PopoverMenu, Tooltip, prelude::*};

use crate::{
    DashboardPanel,
    actions::{menu_button, panel_entry, terminal_entry},
    docker::{self, Image},
    form::Field,
    message,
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
        if docker.compose {
            rows.push(self.render_compose(engine, &docker.containers, cx));
        }
        if docker.containers.is_empty() {
            if !docker.compose {
                rows.push(message("No containers".into()));
            }
        } else {
            rows.extend(
                docker
                    .containers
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
        containers: &[Container],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (summary, healthy) = docker::compose_summary(containers);
        let color = if containers.is_empty() {
            Color::Muted
        } else if healthy {
            Color::Success
        } else {
            Color::Warning
        };
        let up = self.command_button(
            "compose-up",
            IconName::PlayOutlined,
            "Up (detached)",
            engine,
            docker::compose_args(&["up", "--detach"]),
            cx,
        );
        let panel = cx.weak_entity();
        let menu = PopoverMenu::new("compose-menu")
            .trigger_with_tooltip(
                menu_button("compose-menu-trigger".into()),
                Tooltip::text("Actions"),
            )
            .anchor(Anchor::TopRight)
            .menu(move |window, cx| {
                let panel = panel.clone();
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    let menu = terminal_entry(
                        menu,
                        &panel,
                        "Follow logs",
                        format!("{engine} compose logs --follow --tail 200"),
                    );
                    let menu = terminal_entry(
                        menu,
                        &panel,
                        "Up and rebuild",
                        format!("{engine} compose up --detach --build"),
                    );
                    panel_entry(menu, &panel, "Down…", move |panel, window, cx| {
                        let args = docker::compose_args(&["down"]);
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
        row("compose", Some(color), "compose", summary)
            .end_slot(h_flex().child(up).child(menu))
            .into_any_element()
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
