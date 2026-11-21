//! Native DAG view: the dependency graph is laid out by dagre (through
//! `cascade_core::dag`) and painted with the GPU canvas — grid, routed edges
//! with arrowheads — while each ticket is a real, clickable card on top.
//!
//! Stacking is deliberate: a dedicated *pan layer* holds the painted edges and
//! owns dragging, and the cards are siblings rendered after it. A click on a
//! card therefore never reaches the pan handler, and an edge can never be
//! painted over a card.

use std::collections::HashMap;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::*;

use cascade_core::i18n::t;
use cascade_core::models::{Status, Ticket};
use cascade_core::theme as th;

use crate::widgets::*;
use crate::app::Cascade;

const CANVAS_HEIGHT: f32 = 560.0;
const MIN_ZOOM: f32 = 0.35;
const MAX_ZOOM: f32 = 2.6;
/// Below this zoom the card only keeps its code: the title would be a smear.
const TITLE_ZOOM: f32 = 0.52;

impl Cascade {
    pub fn dag_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let tickets = self.tickets.clone();
        let ids: Vec<i64> = tickets.iter().map(|ticket| ticket.id).collect();
        let edges = self.edges.clone();
        let cycle = cascade_core::dag::detect_cycle(&ids, &edges);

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
                            .max_w(px(720.0))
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
                        icon_button("dag-refresh", IconName::RefreshCw, th::MUTED, cx)
                            .tooltip(self.tr("dag.refresh"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dag.fitted = false;
                                this.reload_board();
                                cx.notify();
                            })),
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

        let layout = cascade_core::dag::layout(&ids, &edges);
        self.fit_camera(&layout, window, cx);
        let canvas = self.dag_canvas(&layout, &tickets, cycle.as_deref(), window, cx);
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

    /// Real width of the graph pane, in points (drawer ignored: it floats).
    fn pane_width(&self, window: &Window) -> f32 {
        let viewport = window.viewport_size();
        (f32::from(viewport.width) - 22.0 * 2.0 - 40.0).max(340.0)
    }

    /// Width the camera should fit into: the part of the pane the drawer does
    /// not cover.
    fn fit_width(&self, window: &Window) -> f32 {
        let drawer = if self.selected.is_some() {
            th::DRAWER_WIDTH
        } else {
            0.0
        };
        (self.pane_width(window) - drawer).max(340.0)
    }

    fn canvas_size(&self, window: &Window) -> (f32, f32) {
        (self.pane_width(window), self.dag.height)
    }

    /// Compute the initial "fit" camera once the canvas size is known.
    fn fit_camera(
        &mut self,
        layout: &cascade_core::dag::GraphLayout,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.dag.fitted || layout.width <= 0.0 {
            return;
        }
        let width = self.fit_width(window);
        // Small graphs get a small pane instead of a sea of empty canvas.
        let height = (layout.height + 110.0).clamp(300.0, CANVAS_HEIGHT);
        let zoom = ((width - 24.0) / layout.width)
            .min((height - 24.0) / layout.height)
            .clamp(MIN_ZOOM, 1.25);
        self.dag.height = height;
        self.dag.zoom = zoom;
        self.dag.offset = point(
            px((width - layout.width * zoom) / 2.0),
            px((height - layout.height * zoom) / 2.0),
        );
        self.dag.fitted = true;
        cx.notify();
    }

    fn dag_canvas(
        &mut self,
        layout: &cascade_core::dag::GraphLayout,
        tickets: &[Ticket],
        cycle: Option<&[i64]>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let camera = self.dag;
        let zoom = camera.zoom;
        let offset = camera.offset;
        let selected = self.selected;
        let hover = camera.hover;
        let cycle_nodes: Vec<i64> = cycle.map(|ids| ids.to_vec()).unwrap_or_default();

        // --- painted layer: dot grid + routed edges ---------------------- //
        let paint_layout = layout.clone();
        let paint_cycle = cycle_nodes.clone();
        let paint = canvas(
            move |_bounds, _window, _cx| {},
            move |bounds, _state, window, _cx| {
                let origin = bounds.origin;
                paint_grid(origin, bounds.size, zoom, offset, window);
                paint_edges(
                    &paint_layout,
                    origin,
                    zoom,
                    offset,
                    hover.or(selected),
                    &paint_cycle,
                    window,
                );
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        // Owns panning only. Cards are siblings drawn after it, so a press on
        // a card never starts a pan and a click never lands here.
        let pan_layer = div()
            .id("dag-pan")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if event.click_count >= 2 {
                        this.dag.fitted = false;
                        this.dag.dragging = false;
                        cx.notify();
                        return;
                    }
                    this.dag.dragging = true;
                    this.dag.drag_start = event.position;
                    this.dag.drag_origin = this.dag.offset;
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if !this.dag.dragging || event.pressed_button.is_none() {
                    if this.dag.dragging {
                        this.dag.dragging = false;
                        cx.notify();
                    }
                    return;
                }
                let delta = event.position - this.dag.drag_start;
                this.dag.offset = this.dag.drag_origin + delta;
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.dag.dragging {
                        this.dag.dragging = false;
                        cx.notify();
                    }
                }),
            )
            .child(paint);

        // --- cards ------------------------------------------------------- //
        let by_id: HashMap<i64, &Ticket> =
            tickets.iter().map(|ticket| (ticket.id, ticket)).collect();
        let mut child_count: HashMap<i64, usize> = HashMap::new();
        for edge in &layout.edges {
            *child_count.entry(edge.parent).or_insert(0) += 1;
        }
        let view = cx.entity().downgrade();
        let mut cards: Vec<AnyElement> = Vec::with_capacity(layout.nodes.len());
        for node in &layout.nodes {
            let Some(ticket) = by_id.get(&node.id) else {
                continue;
            };
            let status = ticket.status;
            let id = node.id;
            let is_selected = selected == Some(id);
            let is_hover = hover == Some(id);
            let in_cycle = cycle_nodes.contains(&id);
            let bottleneck = child_count.get(&id).copied().unwrap_or(0) >= 2;
            let accent = if in_cycle { th::DANGER } else { status.dot() };
            let background = if is_selected {
                rgb(0x1C2233)
            } else if is_hover {
                rgb(th::SURFACE_3)
            } else {
                rgb(th::SURFACE_2)
            };
            let border = if is_selected {
                rgb(th::ACCENT)
            } else if is_hover {
                rgb(th::ACCENT_SOFT)
            } else if in_cycle {
                rgb(th::DANGER)
            } else if bottleneck {
                rgb(th::ACCENT).opacity(0.7)
            } else {
                rgb(accent).opacity(0.45)
            };
            let emphasised = is_selected || in_cycle || bottleneck;

            let code_font = (9.6 * zoom).clamp(6.8, 12.0);
            let title_font = (11.4 * zoom).clamp(8.0, 14.0);
            let bar_width = (3.0 * zoom).clamp(2.2, 4.0);
            let pad = (9.0 * zoom).clamp(5.0, 11.0);
            let show_title = zoom >= TITLE_ZOOM;
            let title = crate::drawer::truncate_chars(&ticket.title, if show_title { 40 } else { 12 });

            let mut card = div()
                .id(SharedString::from(format!("dag-node-{}", id)))
                .absolute()
                .left(px(node.x * zoom + f32::from(offset.x)))
                .top(px(node.y * zoom + f32::from(offset.y)))
                .w(px(node.width * zoom))
                .h(px(node.height * zoom))
                .rounded(px((8.0 * zoom).clamp(5.0, 10.0)))
                .bg(background)
                .border(px(if emphasised { 1.8 } else { 1.0 }))
                .border_color(border)
                .shadow_sm()
                .overflow_hidden()
                .flex()
                .items_center()
                .cursor_pointer()
                .child(
                    div()
                        .flex_shrink_0()
                        .w(px(bar_width))
                        .h_full()
                        .bg(rgb(if ticket.blocked() && status != Status::Done {
                            th::DANGER
                        } else {
                            accent
                        })),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .flex_1()
                        .min_w(px(0.0))
                        .px(px(pad))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .flex_shrink_1()
                                        .min_w(px(0.0))
                                        .truncate()
                                        .font_family(th::FONT_MONO)
                                        .text_size(px(code_font))
                                        .text_color(rgb(th::FAINT))
                                        .child(ticket.code.clone()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .w(px((5.0 * zoom).clamp(3.5, 6.0)))
                                        .h(px((5.0 * zoom).clamp(3.5, 6.0)))
                                        .rounded_full()
                                        .bg(rgb(accent)),
                                ),
                        )
                        .children(show_title.then(|| {
                            div()
                                .truncate()
                                .text_size(px(title_font))
                                .text_color(rgb(if status == Status::Done {
                                    th::MUTED
                                } else {
                                    th::TEXT_STRONG
                                }))
                                .child(title.clone())
                        })),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select(Some(id), window, cx);
                }));

            if is_selected {
                // Keeps the selected card readable above its neighbours.
                card = card.shadow_md();
            }

            let hover_view = view.clone();
            cards.push(
                card.on_hover(move |hovered, _window, cx| {
                    let entered = *hovered;
                    let _ = hover_view.update(cx, |this, cx| {
                        let next = if entered {
                            Some(id)
                        } else if this.dag.hover == Some(id) {
                            None
                        } else {
                            this.dag.hover
                        };
                        if this.dag.hover != next {
                            this.dag.hover = next;
                            cx.notify();
                        }
                    });
                })
                .into_any_element(),
            );
        }

        let zoom_label = format!("{}%", (zoom * 100.0).round() as i32);
        let canvas_size = self.canvas_size(window);
        let center = (canvas_size.0 / 2.0, canvas_size.1 / 2.0);

        div()
            .relative()
            .w_full()
            .h(px(camera.height))
            .rounded(px(th::RADIUS_XL))
            .bg(rgb(th::SURFACE))
            .border_1()
            .border_color(rgb(th::BORDER))
            .overflow_hidden()
            .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
                let delta = match event.delta {
                    ScrollDelta::Pixels(delta) => f32::from(delta.y) / 60.0,
                    ScrollDelta::Lines(delta) => delta.y,
                };
                if delta.abs() < f32::EPSILON {
                    return;
                }
                // Keep the wheel for the canvas: the page must not scroll while
                // zooming the graph.
                cx.stop_propagation();
                let factor = if delta > 0.0 { 1.12 } else { 1.0 / 1.12 };
                let previous = this.dag.zoom;
                let next = (previous * factor).clamp(MIN_ZOOM, MAX_ZOOM);
                if (next - previous).abs() < 1e-4 {
                    return;
                }
                // Zoom about the canvas centre so the graph stays put.
                let scale = next / previous;
                let offset = this.dag.offset;
                this.dag.offset = point(
                    px(f32::from(offset.x) * scale + center.0 * (1.0 - scale)),
                    px(f32::from(offset.y) * scale + center.1 * (1.0 - scale)),
                );
                this.dag.zoom = next;
                cx.notify();
            }))
            .child(pan_layer)
            .children(cards)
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
                        icon_button("zoom-out", IconName::ZoomOut, th::MUTED, cx)
                            .tooltip(self.tr("dag.zoom_out"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let next = (this.dag.zoom * 0.85).clamp(MIN_ZOOM, MAX_ZOOM);
                                let scale = next / this.dag.zoom;
                                let offset = this.dag.offset;
                                this.dag.offset = point(
                                    px(f32::from(offset.x) * scale + center.0 * (1.0 - scale)),
                                    px(f32::from(offset.y) * scale + center.1 * (1.0 - scale)),
                                );
                                this.dag.zoom = next;
                                cx.notify();
                            })),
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
                        icon_button("zoom-in", IconName::ZoomIn, th::MUTED, cx)
                            .tooltip(self.tr("dag.zoom_in"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let next = (this.dag.zoom * 1.18).clamp(MIN_ZOOM, MAX_ZOOM);
                                let scale = next / this.dag.zoom;
                                let offset = this.dag.offset;
                                this.dag.offset = point(
                                    px(f32::from(offset.x) * scale + center.0 * (1.0 - scale)),
                                    px(f32::from(offset.y) * scale + center.1 * (1.0 - scale)),
                                );
                                this.dag.zoom = next;
                                cx.notify();
                            })),
                    )
                    .child(
                        icon_button("zoom-fit", IconName::Maximize, th::MUTED, cx)
                            .tooltip(self.tr("dag.fit"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dag.fitted = false;
                                cx.notify();
                            })),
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
            .flex_wrap()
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
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(th::FAINT))
                    .child(self.tr("dag.click_hint")),
            )
    }

    fn waves(&mut self, tickets: &[Ticket], cx: &mut Context<Self>) -> impl IntoElement {
        let language = self.language();
        let mut column = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(section_label(self.tr("dag.waves")));
        let waves = cascade_core::dag::execution_waves(tickets, &self.edges).unwrap_or_default();
        let by_id: HashMap<i64, Ticket> =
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

// --------------------------------------------------------------------------- //
// Canvas painting
// --------------------------------------------------------------------------- //

/// World coordinates → canvas coordinates.
fn project(
    x: f32,
    y: f32,
    zoom: f32,
    offset: Point<Pixels>,
    origin: Point<Pixels>,
) -> Point<Pixels> {
    point(
        origin.x + px(x * zoom + f32::from(offset.x)),
        origin.y + px(y * zoom + f32::from(offset.y)),
    )
}

/// Faint dot grid, so panning has a frame of reference.
fn paint_grid(
    origin: Point<Pixels>,
    size: Size<Pixels>,
    zoom: f32,
    offset: Point<Pixels>,
    window: &mut Window,
) {
    let step = (26.0 * zoom).clamp(16.0, 44.0);
    let dot = 1.3;
    let left = f32::from(origin.x);
    let top = f32::from(origin.y);
    let right = left + f32::from(size.width);
    let bottom = top + f32::from(size.height);
    let start_x = left + (f32::from(offset.x)).rem_euclid(step);
    let start_y = top + (f32::from(offset.y)).rem_euclid(step);

    let mut builder = PathBuilder::fill();
    let mut y = start_y;
    while y < bottom {
        let mut x = start_x;
        while x < right {
            builder.add_polygon(
                &[
                    point(px(x), px(y)),
                    point(px(x + dot), px(y)),
                    point(px(x + dot), px(y + dot)),
                    point(px(x), px(y + dot)),
                ],
                true,
            );
            x += step;
        }
        y += step;
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, rgb(0x191E27));
    }
}

/// Routed edges, painted flat-first so the highlighted ones sit on top.
fn paint_edges(
    layout: &cascade_core::dag::GraphLayout,
    origin: Point<Pixels>,
    zoom: f32,
    offset: Point<Pixels>,
    highlight: Option<i64>,
    cycle: &[i64],
    window: &mut Window,
) {
    let head_size = (7.0 * zoom).clamp(4.5, 8.5);
    for highlighted in [false, true] {
        for edge in &layout.edges {
            let linked = match highlight {
                Some(id) => edge.parent == id || edge.child == id,
                None => false,
            };
            if linked != highlighted || edge.points.len() < 2 {
                continue;
            }
            let in_cycle = cycle.contains(&edge.parent) && cycle.contains(&edge.child);
            let points: Vec<Point<Pixels>> = edge
                .points
                .iter()
                .map(|(x, y)| project(*x, *y, zoom, offset, origin))
                .collect();
            let (color, width) = if in_cycle {
                (rgb(th::DANGER), 1.8)
            } else if highlighted {
                (rgb(th::ACCENT_SOFT), 2.0)
            } else {
                (rgb(0x2F3646), 1.4)
            };
            if let Some(path) = edge_path(&points, width) {
                window.paint_path(path, color);
            }
            let tip = points[points.len() - 1];
            let from = points[points.len() - 2];
            if let Some(head) = arrow_head(tip, from, head_size) {
                window.paint_path(head, color);
            }
        }
    }
}

/// Polyline with rounded corners: curves through the midpoints and uses the
/// dagre waypoints as control points, which reads as a smooth Bezier without
/// cutting the corner into the cards.
fn edge_path(points: &[Point<Pixels>], width: f32) -> Option<Path<Pixels>> {
    let first = *points.first()?;
    let last = *points.last()?;
    let mut builder = PathBuilder::stroke(px(width));
    builder.move_to(first);
    if points.len() == 2 {
        builder.line_to(last);
    } else {
        for window in points.windows(3) {
            let current = window[1];
            let next = window[2];
            let mid = point(
                px((f32::from(current.x) + f32::from(next.x)) / 2.0),
                px((f32::from(current.y) + f32::from(next.y)) / 2.0),
            );
            builder.curve_to(mid, current);
        }
        builder.line_to(last);
    }
    builder.build().ok()
}

/// Filled triangle pointing from `from` towards `tip`.
fn arrow_head(tip: Point<Pixels>, from: Point<Pixels>, size: f32) -> Option<Path<Pixels>> {
    let dx = f32::from(tip.x) - f32::from(from.x);
    let dy = f32::from(tip.y) - f32::from(from.y);
    let length = (dx * dx + dy * dy).sqrt().max(0.001);
    let (ux, uy) = (dx / length, dy / length);
    let (nx, ny) = (-uy, ux);
    let base_x = f32::from(tip.x) - ux * size;
    let base_y = f32::from(tip.y) - uy * size;
    let half = size * 0.45;
    let mut builder = PathBuilder::fill();
    builder.add_polygon(
        &[
            tip,
            point(px(base_x + nx * half), px(base_y + ny * half)),
            point(px(base_x - nx * half), px(base_y - ny * half)),
        ],
        true,
    );
    builder.build().ok()
}
