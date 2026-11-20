//! Native DAG view: dependency graph laid out by `cascade_core::dag`, drawn
//! with the GPU canvas (bezier edges + node cards), pan & zoom included.
//!
//! This replaces the Mermaid/JS rendering of the Python app: layout, hit
//! testing and camera are all native, so there is no web layer to break.

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::*;

use cascade_core::dag::{self, GraphLayout};
use cascade_core::i18n::t;
use cascade_core::models::{Status, Ticket};
use cascade_core::theme as th;

use crate::widgets::*;
use crate::app::Cascade;

const CANVAS_HEIGHT: f32 = 520.0;

impl Cascade {
    pub fn dag_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let tickets = self.tickets.clone();
        let ids: Vec<i64> = tickets.iter().map(|ticket| ticket.id).collect();
        let edges = self.edges.clone();
        let cycle = dag::detect_cycle(&ids, &edges);

        let header = div()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(16.0))
            .mb(px(14.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(strong(self.tr("dag.title"), 16.0, th::TEXT))
                    .child(
                        div()
                            .max_w(px(700.0))
                            .text_size(px(12.2))
                            .text_color(rgb(th::MUTED))
                            .child(self.tr("dag.subtitle")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(stat_chip(
                        tickets.len().to_string(),
                        self.tr("dag.tickets"),
                        th::TEXT,
                    ))
                    .child(stat_chip(
                        self.stats.done.to_string(),
                        self.tr("dag.done"),
                        th::SUCCESS_TEXT,
                    ))
                    .child(stat_chip(
                        self.stats.running.to_string(),
                        self.tr("dag.running"),
                        th::WARNING_TEXT,
                    ))
                    .child(
                        icon_button("dag-refresh", IconName::RefreshCw, th::MUTED, cx).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.dag.fitted = false;
                                this.reload_board();
                                cx.notify();
                            }),
                        ),
                    ),
            );

        let mut content = div().flex().flex_col().child(header);

        if let Some(cycle) = &cycle {
            let path = cycle
                .iter()
                .map(|node| node.to_string())
                .collect::<Vec<_>>()
                .join(" → ");
            content = content.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .p(px(10.0))
                    .mb(px(12.0))
                    .rounded(px(9.0))
                    .bg(rgb(th::DANGER).opacity(0.08))
                    .border_1()
                    .border_color(rgb(th::DANGER).opacity(0.35))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                Icon::new(IconName::TriangleAlert)
                                    .size(px(16.0))
                                    .text_color(rgb(th::DANGER)),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(rgb(0xFCA5A5))
                                    .child(self.tr("dag.cycle_title")),
                            ),
                    )
                    .child(mono(path, 11.5, 0xF87171)),
            );
        }

        if tickets.is_empty() {
            content = content.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .min_h(px(420.0))
                    .rounded(px(th::RADIUS_XL))
                    .bg(rgb(th::SURFACE))
                    .border_1()
                    .border_color(rgb(th::BORDER))
                    .child(
                        Icon::new(IconName::Waypoints)
                            .size(px(30.0))
                            .text_color(rgb(th::FAINT)),
                    )
                    .child(strong(self.tr("dag.empty_title"), 14.0, th::TEXT_STRONG))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb(th::MUTED))
                            .child(self.tr("dag.empty_body")),
                    ),
            );
            return div()
                .id("dag-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .overflow_y_scroll()
                .p(px(18.0))
                .child(content)
                .into_any_element();
        }

        let layout = dag::layout(&ids, &edges);
        self.fit_camera(&layout, window, cx);
        let canvas = self.dag_canvas(&layout, &tickets, cx);
        content = content.child(canvas);
        content = content.child(self.legend(cx));
        content = content.child(self.waves(&tickets, cx));

        div()
            .id("dag-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .overflow_y_scroll()
            .px(px(22.0))
            .pt(px(18.0))
            .pb(px(30.0))
            .child(content)
            .into_any_element()
    }

    fn canvas_size(&self, window: &Window) -> (f32, f32) {
        let viewport = window.viewport_size();
        let drawer = if self.selected.is_some() {
            th::DRAWER_WIDTH
        } else {
            0.0
        };
        let width = (f32::from(viewport.width) - drawer - 22.0 * 2.0 - 40.0).max(340.0);
        (width, CANVAS_HEIGHT)
    }

    /// Compute the initial "fit" camera once the canvas size is known.
    fn fit_camera(&mut self, layout: &GraphLayout, window: &Window, cx: &mut Context<Self>) {
        if self.dag.fitted || layout.width <= 0.0 {
            return;
        }
        let (width, height) = self.canvas_size(window);
        let zoom = ((width - 32.0) / layout.width)
            .min((height - 32.0) / layout.height)
            .clamp(0.3, 1.4);
        self.dag.zoom = zoom;
        self.dag.offset = point(
            px((width - layout.width * zoom) / 2.0),
            px((height - layout.height * zoom) / 2.0),
        );
        if std::env::var("CASCADE_DEBUG_VIEW").is_ok() {
            eprintln!(
                "dag fit: canvas={width}x{height} layout={:.0}x{:.0} zoom={zoom:.2} offset={:?} nodes={}",
                layout.width,
                layout.height,
                self.dag.offset,
                layout.nodes.len()
            );
        }
        self.dag.fitted = true;
        cx.notify();
    }

    fn dag_canvas(&mut self, layout: &GraphLayout, tickets: &[Ticket], cx: &mut Context<Self>) -> impl IntoElement {
        let camera = self.dag;
        let zoom = camera.zoom;
        let offset = camera.offset;
        let layout_for_paint = layout.clone();
        let nodes_for_paint = layout.clone();

        let paint = canvas(
            move |_bounds, _window, _cx| {},
            move |bounds, _state, window, _cx| {
                let origin = bounds.origin;
                for edge in &layout_for_paint.edges {
                    let parent = layout_for_paint
                        .nodes
                        .iter()
                        .find(|node| node.id == edge.parent);
                    let child = layout_for_paint
                        .nodes
                        .iter()
                        .find(|node| node.id == edge.child);
                    let (Some(parent), Some(child)) = (parent, child) else {
                        continue;
                    };
                    let start = point(
                        origin.x + px((parent.x + parent.width) * zoom + f32::from(offset.x)),
                        origin.y + px((parent.y + parent.height / 2.0) * zoom + f32::from(offset.y)),
                    );
                    let end = point(
                        origin.x + px(child.x * zoom + f32::from(offset.x)),
                        origin.y + px((child.y + child.height / 2.0) * zoom + f32::from(offset.y)),
                    );
                    let mid = px((f32::from(start.x) + f32::from(end.x)) / 2.0);
                    let mut builder = PathBuilder::stroke(px(1.4));
                    builder.move_to(start);
                    builder.cubic_bezier_to(
                        end,
                        point(mid, start.y),
                        point(mid, end.y),
                    );
                    if let Ok(path) = builder.build() {
                        window.paint_path(path, rgb(0x3A4155));
                    }
                }
                let _ = &nodes_for_paint;
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let by_id: std::collections::HashMap<i64, &Ticket> =
            tickets.iter().map(|ticket| (ticket.id, ticket)).collect();
        let cycle: Vec<i64> = dag::detect_cycle(
            &layout.nodes.iter().map(|node| node.id).collect::<Vec<_>>(),
            &layout
                .edges
                .iter()
                .map(|edge| (edge.child, edge.parent))
                .collect::<Vec<_>>(),
        )
        .unwrap_or_default();
        let children_count = dag::build_children(
            &layout
                .edges
                .iter()
                .map(|edge| (edge.child, edge.parent))
                .collect::<Vec<_>>(),
        );

        let mut node_elements: Vec<AnyElement> = Vec::new();
        for node in &layout.nodes {
            let Some(ticket) = by_id.get(&node.id) else {
                continue;
            };
            let status = ticket.status;
            let blocked = ticket.blocked();
            let bottleneck = children_count
                .get(&node.id)
                .map(|children| children.len() >= 2)
                .unwrap_or(false);
            let in_cycle = cycle.contains(&node.id);
            let fill = if in_cycle {
                rgb(th::DANGER).opacity(0.16)
            } else {
                rgb(status.dot()).opacity(0.14)
            };
            let border = if in_cycle {
                rgb(th::DANGER)
            } else if bottleneck {
                rgb(th::ACCENT)
            } else {
                rgb(status.dot())
            };
            let border_width = if bottleneck || in_cycle { 2.4 } else { 1.4 };
            let font = (11.0 * zoom).clamp(7.0, 15.0);
            let code_font = (9.5 * zoom).clamp(6.0, 12.0);
            let id = node.id;
            let title = crate::drawer::truncate_chars(&ticket.title, 34);
            let mut element = div()
                .id(SharedString::from(format!("dag-node-{}", node.id)))
                .absolute()
                .left(px(node.x * zoom + f32::from(offset.x)))
                .top(px(node.y * zoom + f32::from(offset.y)))
                .w(px(node.width * zoom))
                .h(px(node.height * zoom))
                .rounded(px(7.0))
                .bg(fill)
                .border(px(border_width))
                .border_color(border)
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(1.0))
                .px(px(9.0 * zoom.max(0.6)))
                .cursor_pointer()
                .child(
                    div()
                        .font_family(th::FONT_MONO)
                        .text_size(px(code_font))
                        .text_color(rgb(th::FAINT))
                        .child(ticket.code.clone()),
                )
                .child(
                    div()
                        .text_size(px(font))
                        .text_color(rgb(th::TEXT))
                        .truncate()
                        .child(title.clone()),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.dag.dragging {
                        return;
                    }
                    this.select(Some(id), window, cx);
                }));
            if blocked {
                element = element.opacity(0.55);
            }
            node_elements.push(element.into_any_element());
        }

        let zoom_label = format!("{}%", (zoom * 100.0).round() as i32);
        div()
            .relative()
            .w_full()
            .h(px(CANVAS_HEIGHT))
            .rounded(px(th::RADIUS_XL))
            .bg(rgb(th::SURFACE))
            .border_1()
            .border_color(rgb(th::BORDER))
            .overflow_hidden()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.dag.dragging = true;
                    this.dag.drag_start = event.position;
                    this.dag.drag_origin = this.dag.offset;
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if !this.dag.dragging {
                    return;
                }
                let delta = event.position - this.dag.drag_start;
                this.dag.offset = this.dag.drag_origin + delta;
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.dag.dragging = false;
                    cx.notify();
                }),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                let delta = match event.delta {
                    ScrollDelta::Pixels(delta) => f32::from(delta.y) / 120.0,
                    ScrollDelta::Lines(delta) => delta.y,
                };
                if delta.abs() < f32::EPSILON {
                    return;
                }
                let factor = if delta > 0.0 { 1.1 } else { 0.9 };
                this.dag.zoom = (this.dag.zoom * factor).clamp(0.3, 3.5);
                cx.notify();
            }))
            .child(paint)
            .children(node_elements)
            .child(
                div()
                    .absolute()
                    .top(px(10.0))
                    .left(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(1.0))
                    .px(px(4.0))
                    .py(px(2.0))
                    .rounded(px(th::RADIUS_MD))
                    .bg(rgb(th::SURFACE_2).opacity(0.94))
                    .border_1()
                    .border_color(rgb(th::BORDER))
                    .child(
                        icon_button("zoom-out", IconName::ZoomOut, th::MUTED, cx).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.dag.zoom = (this.dag.zoom * 0.85).clamp(0.3, 3.5);
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        div()
                            .min_w(px(42.0))
                            .text_center()
                            .font_family(th::FONT_MONO)
                            .text_size(px(10.8))
                            .text_color(rgb(th::MUTED))
                            .child(zoom_label),
                    )
                    .child(
                        icon_button("zoom-in", IconName::ZoomIn, th::MUTED, cx).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.dag.zoom = (this.dag.zoom * 1.18).clamp(0.3, 3.5);
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        icon_button("zoom-fit", IconName::Maximize, th::MUTED, cx).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.dag.fitted = false;
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(8.0))
                    .left(px(10.0))
                    .text_size(px(10.5))
                    .text_color(rgb(th::FAINT))
                    .child(self.tr("dag.zoom_hint")),
            )
    }

    fn legend(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let _ = cx;
        let language = self.language();
        div()
            .flex()
            .items_center()
            .gap(px(14.0))
            .my(px(14.0))
            .children(Status::ALL.into_iter().map(|status| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .w(px(8.0))
                            .h(px(8.0))
                            .rounded(px(3.0))
                            .bg(rgb(status.dot()).opacity(0.9)),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(th::MUTED))
                            .child(cascade_core::i18n::status_label(language, status.as_str())),
                    )
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .ml(px(6.0))
                    .child(
                        div()
                            .w(px(16.0))
                            .h(px(8.0))
                            .rounded(px(3.0))
                            .border_2()
                            .border_color(rgb(th::ACCENT)),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(th::MUTED))
                            .child(self.tr("dag.legend_bottleneck")),
                    ),
            )
    }

    fn waves(&mut self, tickets: &[Ticket], cx: &mut Context<Self>) -> impl IntoElement {
        let language = self.language();
        let ids: Vec<i64> = tickets.iter().map(|ticket| ticket.id).collect();
        let mut column = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(section_label(self.tr("dag.waves")));
        let waves = dag::execution_waves(tickets, &self.edges).unwrap_or_default();
        let by_id: std::collections::HashMap<i64, Ticket> =
            tickets.iter().map(|ticket| (ticket.id, ticket.clone())).collect();
        for (index, wave) in waves.iter().enumerate() {
            let mut row = div()
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .min_w(px(58.0))
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(th::FAINT))
                        .child(t(
                            language,
                            "dag.wave",
                            &[("number", &(index + 1).to_string())],
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .flex_wrap()
                        .children(wave.iter().filter_map(|id| {
                            let ticket = by_id.get(id)?;
                            Some(self.wave_ticket(ticket.clone(), cx))
                        })),
                );
            row = row.child(div().flex_1());
            column = column.child(row);
        }
        let _ = ids;
        column
    }

    fn wave_ticket(&mut self, ticket: Ticket, cx: &mut Context<Self>) -> impl IntoElement {
        let status = ticket.status;
        let id = ticket.id;
        let title = crate::drawer::truncate_chars(&ticket.title, 42);
        let blocked = ticket.blocked() && ticket.status != Status::Done;
        div()
            .id(SharedString::from(format!("wave-ticket-{}", ticket.id)))
            .flex()
            .items_center()
            .gap(px(7.0))
            .px(px(10.0))
            .py(px(5.0))
            .rounded(px(7.0))
            .bg(rgb(th::SURFACE))
            .border_1()
            .border_color(rgb(th::BORDER))
            .cursor_pointer()
            .hover(|style| style.border_color(rgb(th::BORDER_STRONG)))
            .child(dot(status.dot(), 6.0))
            .child(mono(ticket.code.clone(), 10.5, th::FAINT))
            .child(
                div()
                    .max_w(px(280.0))
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(rgb(th::TEXT_SOFT))
                    .child(title),
            )
            .children(if blocked {
                Some(
                    Icon::new(IconName::Lock)
                        .size(px(11.0))
                        .text_color(rgb(th::DANGER_TEXT)),
                )
            } else {
                None
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select(Some(id), window, cx);
            }))
    }
}
