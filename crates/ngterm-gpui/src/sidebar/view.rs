//! How the sidebar is drawn (upstream's `SidebarCellView`, `SidebarRowView`, `BadgeView` and the cell builder in
//! `WorkspaceSidebar+RowRendering.swift`; `WindowContentView.swift`'s `sidebarColumn`, `sidebarDivider` and
//! `bottomBar`): the column in the sidebar color, its rows (a workspace or parent row's disclosure, the leading glyph,
//! the name or the rename field, a workspace row's hover "+", a folded parent's companion marker, the agent-status
//! glyph and the unseen badge; the selection pill behind a selected row), the drop highlight, the empty flagged view's
//! hint with its Add Sessions… link, the footer, and the divider with its grab handle overhanging the terminal.
//!
//! A row's indent follows its depth: a session under its workspace one level, a companion under its parent two
//! (upstream's outline indents a level per nesting). Every row keeps the same trailing edge, the name taking what is
//! left, so no row's status glyph or badge runs past the sidebar (upstream's #841).
//!
//! The element ids are upstream's accessibility ids: `workspace-row`/`session-row` on the name (a companion's labelled
//! `companion`, its name the value), `workspace-icon`/`session-icon`, `edit-field`, `workspace-add-session`,
//! `companion-marker`, `notify-badge`, `agent-status`, and the footer's `add-session`, `focus-filter-toggle`,
//! `flagged-view-toggle`, and the empty flagged view's `flagged-empty-add`; this build's own `sidebar-search-empty` and
//! `sidebar-search-empty-clear` for the empty search.
//!
//! Under a session search a match's matched part is semibold, a parent kept as its companion's context is dimmed, and
//! while the search field holds the keyboard a ring marks the match its Return opens.

use std::rc::Rc;

use crate::chrome::button::Button as ChromeButton;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{Escape, Input};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, CursorStyle, DismissEvent, DragMoveEvent, ElementId,
    EmptyView, EntityId, ExternalPaths, Font, FontWeight, HighlightStyle, Hsla, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, StyledText,
    WeakEntity, Window, deferred, div, prelude::FluentBuilder as _, px, rgb,
};
use uuid::Uuid;

use super::drag::{DragPayload, DropView, Highlight};
use super::look::{
    BADGE_FONT_SIZE, BADGE_GAP, BADGE_HEIGHT, BADGE_RED, BADGE_TEXT_ROOM, CONTENT_INSET, DISCLOSURE, DIVIDER_HANDLE,
    EDGE_PILL_INSET_X, FOOTER_BUTTON, FOOTER_GAP, FOOTER_PADDING, GAP, Look, PILL_INSET_X, PILL_RADIUS, TopLevel,
    color,
};
use super::rows::{CompanionStatus, badge_text};
use super::{
    DividerDrag, EMPTY_FLAGGED, EMPTY_FLAGGED_ADD, EMPTY_SEARCH_CLEAR, FooterAction, MenuOwner, RowDrag, RowGroup,
    RowKind, Sidebar, SidebarRow, context, empty_search_hint,
};
use super::{info, menu, progress};
use crate::fitted_text::{fitted, text_width, visible_range};
use crate::interface_glyph;
use crate::row_icon::{self, Glyph, SLOT};
use crate::status_glyph;

/// The drop highlight's color: macOS `systemBlue`, as the outline view's drop indicator.
const DROP_ACCENT: u32 = 0x000A_84FF;
/// The drop line's thickness.
const DROP_LINE: f32 = 2.0;
/// The empty flagged view's hint: its distance from the top and the sides, and its text's opacity.
const HINT_INSETS: (f32, f32) = (40.0, 16.0);
const HINT_ALPHA: f64 = 0.55;
/// A parent row kept only as its companion's context: its name's and icons' opacity.
const CONTEXT_ALPHA: f32 = 0.5;
/// The ring around the match the search field's Return opens: its fill and its line, in the foreground.
const CURSOR_FILL: f64 = 0.06;
const CURSOR_LINE: f64 = 0.45;
/// What assistive technology asks of a row that folds, and whether the row opens. UIA has no other press for a workspace
/// row.
const FOLDS: [(gpui_kit::accesskit::Action, bool); 2] = [
    (gpui_kit::accesskit::Action::Expand, true),
    (gpui_kit::accesskit::Action::Collapse, false),
];
/// The search field's padding atop the column while the toolbar is hidden.
const COLUMN_FIELD_PADDING: f32 = 8.;

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.settle_drags(cx);
        let root = div()
            .id("sidebar")
            .debug_selector(|| "sidebar".to_owned())
            .flex_none()
            .h_full();
        if !self.shown {
            return root.into_any_element();
        }
        #[expect(clippy::cast_possible_truncation, reason = "a sidebar width is a few hundred points")]
        let width = self.width() as f32;
        root.flex()
            .flex_row()
            .on_drag_move::<DividerDrag>(cx.listener(|this, event: &DragMoveEvent<DividerDrag>, window, cx| {
                cx.set_active_drag_cursor_style(CursorStyle::ResizeLeftRight, window);
                this.divider_moved(f64::from(event.event.position.x), f64::from(event.bounds.origin.x), cx);
            }))
            .child(self.column(width, window, cx))
            .child(self.divider())
            .into_any_element()
    }
}

impl Sidebar {
    /// The sidebar's column: the rows over the footer, in the sidebar color.
    fn column(&self, width: f32, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = self.look;
        let key = window.is_window_active();
        let cursor_shown = self.search_focused(window, cx);
        let rows: Vec<AnyElement> = (0..self.rows.len())
            .map(|index| self.row_element(index, key, cursor_shown, window, cx))
            .collect();
        let field = self
            .search_field
            .as_ref()
            .filter(|_| self.context.search_in_column)
            .map(|(field, _)| {
                div()
                    .flex_none()
                    .px(px(COLUMN_FIELD_PADDING))
                    .pt(px(COLUMN_FIELD_PADDING))
                    .pb(px(COLUMN_FIELD_PADDING / 2.))
                    .child(field.clone())
            });
        let list = div()
            .id("sidebar-list")
            .size_full()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_drag_move::<RowDrag>(cx.listener(|this, event: &DragMoveEvent<RowDrag>, _, cx| {
                let position = event.event.position;
                if !event.bounds.contains(&position) {
                    if this.drag.over {
                        this.end_drag(false, cx);
                    }
                    return;
                }
                let payload = event.drag(cx).payload.clone();
                this.rows_dragged_over(&payload, f64::from(position.y), cx);
            }))
            .on_drop::<RowDrag>(cx.listener(|this, drag: &RowDrag, window, cx| {
                let y = f64::from(window.mouse_position().y);
                this.rows_dropped(&drag.payload, y, cx);
            }))
            .on_drag_move::<ExternalPaths>(cx.listener(|this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                let position = event.event.position;
                if event.bounds.contains(&position) {
                    this.folders_dragged_over(f64::from(position.y), cx);
                } else if this.drag.over {
                    this.end_drag(false, cx);
                }
            }))
            .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                let y = f64::from(window.mouse_position().y);
                this.folders_dropped(paths, y, window, cx);
            }))
            .children(rows);
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(width))
            .h_full()
            .bg(crate::chrome::sidebar_fill(
                &look.colors,
                crate::chrome::see_through(window, cx),
                crate::chrome::translucency(cx).sidebar_shift,
            ))
            .text_color(look.text(false))
            .text_size(px(look.font_size))
            .children(field)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .child(list)
                    .when(self.context.empty_flagged, |area| area.child(self.empty_hint(cx)))
                    .when(!self.context.empty_flagged && self.context.empty_search, |area| {
                        area.child(self.empty_search(cx))
                    }),
            )
            .child(self.footer(cx))
    }

    /// Row `index`.
    fn row_element(
        &self,
        index: usize,
        key: bool,
        cursor_shown: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = &self.rows[index];
        let id = row.id;
        let look = self.look;
        let selected = matches!(row.kind, RowKind::Session { selected: true, .. });
        let workspace = row.is_workspace();
        #[expect(clippy::cast_possible_truncation, reason = "sidebar width is at most 560 points")]
        let info_width =
            self.width() as f32 - look.content_left() - CONTENT_INSET - row_lead(row, &look) - icon_width(row);
        let mut element = div()
            .id(ElementId::Uuid(id))
            .debug_selector(|| format!("row:{}", row.label))
            .relative()
            .flex_none()
            .w_full()
            .h(px(look.row_height()
                + if row.info.is_empty() {
                    0.
                } else {
                    info::line_height(look, window)
                }))
            .pl(px(look.content_left()))
            .pr(px(CONTENT_INSET))
            .text_color(look.text(selected))
            .when(selected, |element| element.child(pill(look.pill(key), row, &look)))
            .when(cursor_shown && row.search.cursor, |element| {
                element.child(cursor_ring(row, &look))
            })
            .when(row.search.context, |element| element.opacity(CONTEXT_ALPHA))
            .child(self.row_content(row, selected, window, cx))
            .when(!row.info.is_empty(), |element| {
                element.child(
                    div()
                        .absolute()
                        .top(px(look.row_height() - look.metrics().info_spacing))
                        .left(px(look.content_left() + row_lead(row, &look) + icon_width(row)))
                        .right(px(CONTENT_INSET))
                        .child(info::element(&row.info, look, selected, info_width, window)),
                )
            })
            .children(self.drop_marker(index))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.standard_click() {
                    this.row_clicked(id, event.click_count(), event.modifiers(), window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, _| this.secondary_pressed(id)),
            );
        if workspace {
            element = element.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                this.set_hovered(id, *hovered, cx);
            }));
        }
        element = self.with_drag(element, row);
        let sidebar = cx.entity().downgrade();
        element
            .context_menu(move |popup, window, cx| row_menu(&sidebar, id, popup, window, cx))
            .into_any_element()
    }

    /// `element` made draggable where row `row` drags: a session row in every layout, a workspace row only in the
    /// ordinary tree, nothing during a rename or a search.
    fn with_drag(
        &self,
        mut element: gpui_kit::Stateful<gpui_kit::Div>,
        row: &SidebarRow,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let (id, look, workspace) = (row.id, self.look, row.is_workspace());
        // session rows drag in every flagged layout too; a workspace row only in the ordinary tree, as the flagged tree
        // omits workspaces with nothing flagged and so has no slot to aim a workspace at
        // a search's rows are not the tree's, so a drop among them has no place to land
        let draggable = (!workspace || self.context.drop.view == DropView::Tree) && !self.searching();
        if draggable && self.editing.is_none() {
            let payload = if workspace {
                DragPayload {
                    workspace: true,
                    ids: vec![id],
                }
            } else {
                DragPayload {
                    workspace: false,
                    ids: context::dragged_sessions(&self.context, id),
                }
            };
            let drag = RowDrag {
                payload,
                label: row.label.clone(),
                look,
            };
            element = element.on_drag(drag, |drag, _, _, cx| {
                let preview = DragPreview {
                    label: drag.label.clone().into(),
                    look: drag.look,
                };
                cx.new(|_| preview)
            });
        }
        element
    }

    /// A row's content, leading to trailing.
    fn row_content(&self, row: &SidebarRow, selected: bool, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let look = self.look;
        // the disclosure and the hover "+" keep the theme's ink (`Look::icon`); a tint colors only the glyph and the name
        let (name_ink, glyph_ink) = look.row_inks(row.tint, selected);
        let workspace = row.is_workspace();
        let shows_add = workspace && self.hovered == Some(row.id) && self.context.row_add_session;
        let status = row.status.as_ref();
        let trailing = trailing_width(window, row, status.is_some(), shows_add);
        let lead = row_lead(row, &look);
        #[expect(clippy::cast_possible_truncation, reason = "a sidebar width is a few hundred points")]
        let available = self.width() as f32 - look.content_left() - CONTENT_INSET - lead - icon_width(row) - trailing;
        let content = div()
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .h(px(look.row_height()))
            .min_w(px(0.));
        let content = match (row.kind, row.group()) {
            // hidden chevrons take the disclosure and its strip with them (#909)
            (RowKind::Workspace { .. }, _) if !look.chevrons => content,
            // a search shows every workspace it keeps open, with nothing to fold
            (RowKind::Workspace { .. }, _) if self.searching() => content.pl(px(look.metrics().nested_indent)),
            (RowKind::Workspace { expanded }, _) => content
                .child(Self::disclosure(row.id, expanded, &look, selected, cx))
                .child(div().flex_none().w(px(look.metrics().nested_indent - DISCLOSURE))),
            // a parent's disclosure takes the last of its indent, right before its glyph
            (_, RowGroup::Parent { expanded }) => content
                .child(div().flex_none().w(px(lead - DISCLOSURE)))
                .child(Self::disclosure(row.id, expanded, &look, selected, cx)),
            _ => content.pl(px(lead)),
        };
        content
            .when(row.icon_visible, |content| {
                let id = row.id;
                content
                    .child(leading_icon(row, glyph_ink).when(workspace, |icon| {
                        icon.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.icon_clicked(id, cx);
                        }))
                    }))
                    .child(div().flex_none().w(px(GAP)))
            })
            .child(self.name_column(row, name_ink, available, window, cx))
            .child(div().flex_none().w(px(GAP)))
            .when(shows_add, |content| {
                content.child(Self::add_button(
                    row.id,
                    &look,
                    selected,
                    self.context.menu.server_blocked(),
                    cx,
                ))
            })
            .when_some(row.folded_attention.first(), |content, lead| {
                content.child(companion_marker(row, lead))
            })
            .when_some(status, |content, look| {
                content.child(status_glyph::glyph(look, status_glyph::animations_enabled(cx)))
            })
            .when(row.badge > 0, |content| content.child(badge(row.badge)))
            .into_any_element()
    }

    /// The name with the progress bar under the row's last line of text, as wide as the name.
    fn name_column(
        &self,
        row: &SidebarRow,
        ink: Hsla,
        available: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bar = row.progress.map(|shown| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(progress_top(row, self.look, window)))
                .child(progress::bar(shown, available, status_glyph::animations_enabled(cx)))
        });
        div()
            .relative()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .items_center()
            .child(self.name(row, ink, available, window, cx))
            .children(bar)
            .into_any_element()
    }

    /// The font of a row's name. GPUI's virtual system family loses the weight where it falls back, as on Linux, so
    /// this names the family the theme found behind it.
    fn name_font(&self, workspace: bool, window: &Window, cx: &App) -> Font {
        Font {
            family: cx.theme().font_family.clone(),
            weight: self.look.name_weight(workspace),
            ..window.text_style().font()
        }
    }

    /// The name, or the rename field while this row is renamed; the full name shows on hover only while the row is too
    /// narrow for it; a hidden icon's connection notice and a shown progress report also show when the name fits
    /// (upstream's `updateNameTooltip`).
    fn name(
        &self,
        row: &SidebarRow,
        ink: Hsla,
        available: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(editing) = self.editing.as_ref().filter(|editing| editing.id == row.id) {
            return div()
                .flex_1()
                .min_w(px(0.))
                .debug_selector(|| "edit-field".to_owned())
                .on_action(cx.listener(|this, _: &Escape, _, cx| this.finish_rename(false, cx)))
                // a press anywhere else commits, as the field losing the keyboard does: the disclosure, the hover "+"
                // and the rows take no focus, so no blur commits
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.finish_rename(true, cx)))
                .child(
                    Input::new(&editing.input)
                        .id("edit-field")
                        .accessibility_id("edit-field")
                        .h(px(self.look.row_height() - 4.0)),
                )
                .into_any_element();
        }
        let workspace = row.is_workspace();
        let font = self.name_font(workspace, window, cx);
        let label: SharedString = row.label.clone().into();
        let shown = fitted(&label, available, self.look.font_size, &font, window);
        let truncated = text_width(window, &shown, self.look.font_size, font.clone()) > available;
        let matched = row
            .search
            .matched
            .clone()
            .and_then(|range| visible_range(range, shown.len()));
        let row_id = if workspace { "workspace-row" } else { "session-row" };
        // a companion's name is the row's value, so its role goes in the label (upstream's accessibility label)
        let companion = matches!(row.group(), RowGroup::Companion { .. });
        let tooltip = name_tooltip(row, truncated);
        self.accessible_name(row, row_id, cx)
            .when(companion, |name| {
                name.aria_label("companion")
                    .aria_value(label.clone())
                    .debug_selector(|| "companion-row".to_owned())
            })
            .when(!companion, |name| {
                let selector = format!("name:{label}");
                name.aria_label(label.clone()).debug_selector(move || selector)
            })
            .flex_1()
            .min_w(px(0.))
            // the compact density lifts the name off the row's center (upstream's `titleLift`)
            .relative()
            .top(px(-self.look.metrics().name_lift))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .font(font)
            .text_color(ink)
            .child(match matched {
                Some(range) => StyledText::new(shown)
                    .with_highlights([(
                        range,
                        HighlightStyle {
                            font_weight: Some(FontWeight::SEMIBOLD),
                            ..HighlightStyle::default()
                        },
                    )])
                    .into_any_element(),
                None => shown.into_any_element(),
            })
            .when_some(tooltip, |name, text| {
                name.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
            })
            .into_any_element()
    }

    /// The node of row `row` for assistive technology: its state, and its press. The pointer's clicks are the whole
    /// row's ([`Self::row_element`]), so the name hears only the press.
    fn accessible_name(
        &self,
        row: &SidebarRow,
        row_id: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let id = row.id;
        // a search shows every workspace it keeps open, with nothing to fold
        let expanded = row.expanded().filter(|_| !row.is_workspace() || !self.searching());
        div()
            .id(row_id)
            .accessibility_id(row_id)
            .role(gpui_kit::Role::TreeItem)
            .when_some(row.selected(), gpui_kit::StatefulInteractiveElement::aria_selected)
            .when_some(expanded, |name, expanded| {
                let name = name.aria_expanded(expanded);
                FOLDS.into_iter().fold(name, |name, (action, open)| {
                    let sidebar = cx.entity().downgrade();
                    name.on_a11y_action(action, move |_, _, cx| {
                        let _ = sidebar.update(cx, |this, cx| this.fold_requested(id, open, cx));
                    })
                })
            })
            .when(self.takes_press(row), |name| {
                name.on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    if event.is_keyboard() {
                        this.row_pressed(id, cx);
                    }
                }))
            })
    }

    /// A workspace row's disclosure, or a parent row's: opens or folds the row (a parent's companions) at once,
    /// whatever the whole-row setting.
    fn disclosure(id: Uuid, expanded: bool, look: &Look, selected: bool, cx: &mut Context<Self>) -> impl IntoElement {
        ChromeButton::with_element_id("disclosure")
            .debug_selector(move || format!("disclosure:{id}"))
            .flex_none()
            .size(px(DISCLOSURE))
            .rounded(px(4.))
            .wash(look.text(selected))
            .hint(if expanded { "Collapse" } else { "Expand" }, &look.colors)
            .child(row_icon::icon(Glyph::Disclosure { expanded }, look.icon(selected)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.cancel_toggle();
                this.toggle(id, cx);
            }))
    }

    /// A workspace row's hover "+": a session in that workspace.
    fn add_button(id: Uuid, look: &Look, selected: bool, blocked: bool, cx: &mut Context<Self>) -> impl IntoElement {
        ChromeButton::new("workspace-add-session")
            .disabled(blocked)
            .debug_selector(move || format!("workspace-add-session:{id}"))
            .flex_none()
            .size(px(SLOT))
            .rounded(px(4.))
            .wash(look.text(selected))
            .hint("New Session", &look.colors)
            .child(row_icon::icon(
                interface_glyph::WORKSPACE_ADD_SESSION,
                look.icon(selected),
            ))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.add_session_clicked(id);
            }))
    }

    /// Where a drop would land on row `index`: a line above or below it, or a frame around it.
    fn drop_marker(&self, index: usize) -> Option<AnyElement> {
        let accent: Hsla = rgb(DROP_ACCENT).into();
        let marker = match self.drag.highlight? {
            Highlight::OnRow(on) if on == index => div()
                .absolute()
                .left(px(pill_left(&self.rows[index], &self.look)))
                .right(px(PILL_INSET_X))
                .top(px(self.look.metrics().pill_inset_y))
                .bottom(px(self.look.metrics().pill_inset_y))
                .rounded(px(PILL_RADIUS))
                .border(px(DROP_LINE))
                .border_color(accent),
            Highlight::Above(above) if above == index => {
                div().absolute().left_0().right_0().top_0().h(px(DROP_LINE)).bg(accent)
            }
            Highlight::Below(below) if below == index => div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(DROP_LINE))
                .bg(accent),
            _ => return None,
        };
        Some(marker.into_any_element())
    }

    /// The footer (upstream's `bottomBar`): New Workspace and the add-session menu on the left, the focus filter and
    /// the flagged view toggles on the right, each hidden by its Interface setting.
    fn footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.context.footer;
        let sidebar = cx.entity().downgrade();
        let run = move |action: FooterAction, _: &mut Context<Self>| {
            let sidebar = sidebar.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                if let Some(entity) = sidebar.upgrade() {
                    entity.update(cx, |this, cx| this.footer_action(action.clone(), window, cx));
                }
            }
        };
        let focus_tip = if state.filter_on {
            "Show all workspaces"
        } else {
            "Show only focused workspaces"
        };
        let flagged_tip = if state.flagged_mode {
            "Show all sessions"
        } else {
            "Show flagged sessions"
        };
        // no entering an empty flagged view; the way back to the tree always works
        let flagged_usable = state.flagged_mode || state.has_flagged;
        let blocked = self.context.menu.server_blocked();
        div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(FOOTER_GAP))
            .px(px(FOOTER_PADDING.0))
            .py(px(FOOTER_PADDING.1))
            .when(state.new_workspace, |footer| {
                footer.child(
                    footer_button(
                        "new-workspace",
                        interface_glyph::NEW_WORKSPACE,
                        "New Workspace",
                        &self.look,
                    )
                    .disabled(blocked)
                    .on_click(run(FooterAction::NewWorkspace, cx)),
                )
            })
            .when(state.new_session, |footer| {
                footer.child(Self::add_session_menu(&self.look, blocked, cx))
            })
            .child(div().flex_1())
            .when(state.focus_filter, |footer| {
                let glyph = if state.filter_on {
                    Glyph::Grid { filled: true }
                } else {
                    interface_glyph::FOCUS_FILTER
                };
                footer.child(
                    footer_button("focus-filter-toggle", glyph, focus_tip, &self.look)
                        .aria_label("Toggle Workspace Filter")
                        // the filter's on/off, upstream's accessibility value
                        .toggled(state.filter_on)
                        // nothing marked, nothing to filter to: the store refuses an empty set too
                        .disabled(!state.has_members)
                        .on_click(run(FooterAction::ToggleFocusFilter, cx)),
                )
            })
            .when(state.flagged_view, |footer| {
                let glyph = if state.flagged_mode {
                    Glyph::Flag { filled: true }
                } else {
                    interface_glyph::FLAGGED_VIEW
                };
                footer.child(
                    footer_button("flagged-view-toggle", glyph, flagged_tip, &self.look)
                        .aria_label("Toggle Flagged View")
                        .toggled(state.flagged_mode)
                        .disabled(!flagged_usable)
                        .on_click(run(FooterAction::ToggleFlaggedView, cx)),
                )
            })
    }

    /// The footer's add-session menu: New Session and Open Directory…, opening upward. The sidebar holds the keyboard
    /// for it until it closes.
    fn add_session_menu(look: &Look, blocked: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar = cx.entity().downgrade();
        let closing = sidebar.clone();
        footer_button("add-session", interface_glyph::NEW_SESSION, "New Session", look)
            .aria_label("Add session")
            .disabled(blocked)
            .menu(gpui_kit::Anchor::BottomLeft, move |popup: PopupMenu, _, cx| {
                let mut popup = popup.item(footer_item(&sidebar, "New Session", FooterAction::NewSession));
                let mut remote = false;
                if let Some(entity) = sidebar.upgrade() {
                    let menu = cx.entity();
                    entity.update(cx, |this, cx| this.menu_opened(MenuOwner::AddSession, &menu, cx));
                    let context = &entity.read(cx).context;
                    remote = context.menu.remote.is_some();
                    // a profile's shell would run on this machine, which a remote window shows only from its server
                    for profile in context.shell_profiles.iter().filter(|_| !remote) {
                        popup = popup.item(shell_profile_item(&sidebar, profile, context.live_restore));
                    }
                }
                popup.item(footer_item(&sidebar, "Open Directory…", FooterAction::OpenDirectory).disabled(remote))
            })
            .on_menu_open_change(move |open, _, cx| {
                if let Some(entity) = closing.upgrade().filter(|_| !open) {
                    entity.update(cx, Sidebar::add_session_menu_closed);
                }
            })
    }

    /// The 1-point divider and its wider grab handle, drawn over the terminal's edge (upstream's `sidebarDivider`).
    fn divider(&self) -> impl IntoElement {
        let overhang = (DIVIDER_HANDLE - 1.0) / 2.0;
        div()
            .relative()
            .flex_none()
            .w(px(1.))
            .h_full()
            .bg(self.look.separator())
            .child(
                deferred(
                    div()
                        .id("sidebar-divider")
                        .debug_selector(|| "sidebar-divider".to_owned())
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(-overhang))
                        .w(px(DIVIDER_HANDLE))
                        .cursor_ew_resize()
                        .on_drag(DividerDrag, |_, _, _, cx| cx.new(|_| EmptyView)),
                )
                .with_priority(1),
            )
    }
}

/// Row `id`'s context menu, built as it opens: the sidebar holds the keyboard for it until it closes.
fn row_menu(
    sidebar: &WeakEntity<Sidebar>,
    id: Uuid,
    popup: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(entity) = sidebar.upgrade() else {
        return popup;
    };
    let entries = entity.read(cx).menu_entries(id);
    if entries.is_empty() {
        // never drawn, so never dismissed: it holds nothing
        return popup;
    }
    let (menu, opened) = (cx.entity_id(), cx.entity());
    entity.update(cx, |this, cx| this.menu_opened(MenuOwner::Row, &opened, cx));
    // the subscription needs the menu built; it lives as long as the menu
    let closing = sidebar.clone();
    cx.defer_in(window, move |_, _, cx| {
        cx.subscribe_self(move |_, _: &DismissEvent, cx| menu_closed(&closing, menu, cx))
            .detach();
    });
    let target = sidebar.clone();
    let perform: menu::Perform = Rc::new(move |action, window, cx| {
        if let Some(entity) = target.upgrade() {
            entity.update(cx, |this, cx| this.perform(action, window, cx));
        }
    });
    menu::build(popup, entries, &perform, window, cx)
}

fn menu_closed(sidebar: &WeakEntity<Sidebar>, menu: EntityId, cx: &mut App) {
    if let Some(entity) = sidebar.upgrade() {
        entity.update(cx, |this, cx| this.menu_closed(menu, cx));
    }
}

/// A shell choice, including whether it starts fresh rather than resuming a live process.
fn shell_profile_item(
    sidebar: &WeakEntity<Sidebar>,
    profile: &ngterm_core::shell_profiles::ShellProfile,
    live_restore: bool,
) -> PopupMenuItem {
    footer_item(
        sidebar,
        shell_profile_label(profile, live_restore),
        FooterAction::ShellProfile(profile.clone()),
    )
}

/// A profile's menu label: marked "(fresh shell)" only where sessions are restored live and Live cannot run it, as
/// Settings' hint says; outside Live every session starts fresh alike.
pub(super) fn shell_profile_label(profile: &ngterm_core::shell_profiles::ShellProfile, live_restore: bool) -> String {
    if live_restore && profile.live_shell().is_none() {
        format!("{} (fresh shell)", profile.name)
    } else {
        profile.name.clone()
    }
}

/// An item of the footer's add-session menu, running `action`.
fn footer_item(sidebar: &WeakEntity<Sidebar>, label: impl Into<SharedString>, action: FooterAction) -> PopupMenuItem {
    let sidebar = sidebar.clone();
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        if let Some(entity) = sidebar.upgrade() {
            entity.update(cx, |this, cx| this.footer_action(action.clone(), window, cx));
        }
    })
}

/// A footer control: a borderless 24x22 button with a glyph and the hover text `hint`.
fn footer_button(id: &'static str, glyph: Glyph, hint: &'static str, look: &Look) -> ChromeButton {
    ChromeButton::new(id)
        .w(px(FOOTER_BUTTON.0))
        .h(px(FOOTER_BUTTON.1))
        .rounded(px(5.))
        .wash(look.text(false))
        .hint(hint, &look.colors)
        .child(row_icon::icon(glyph, look.text(false)))
}

/// The selection pill behind a selected row, inset by the density's.
fn pill(fill: Hsla, row: &SidebarRow, look: &Look) -> impl IntoElement {
    let inset_y = look.metrics().pill_inset_y;
    div()
        .debug_selector(|| "selection-pill".to_owned())
        .absolute()
        .left(px(pill_left(row, look)))
        .right(px(PILL_INSET_X))
        .top(px(inset_y))
        .bottom(px(inset_y))
        .rounded(px(PILL_RADIUS))
        .bg(fill)
}

/// A row's leading glyph, with a remote row's stream notice as its hover text and its tint as its accessibility value
/// (`<color> tint`, upstream's `SidebarCellView.tint`).
fn leading_icon(row: &SidebarRow, color: Hsla) -> gpui_kit::Stateful<gpui_kit::Div> {
    let tooltip = row.icon_tooltip.clone().map(SharedString::from);
    let (id, name) = if row.is_workspace() {
        ("workspace-icon", "Workspace")
    } else {
        ("session-icon", "Session")
    };
    div()
        .id(id)
        .accessibility_id(id)
        .role(gpui_kit::Role::Image)
        .aria_label(tooltip.clone().unwrap_or(SharedString::from(name)))
        .debug_selector(move || id.to_owned())
        .when_some(row.tint, |icon, tint| {
            let value = format!("{} tint", tint.color().wire());
            icon.debug_selector({
                let value = value.clone();
                move || format!("{id}:{value}")
            })
            .aria_value(value)
        })
        .flex_none()
        .size(px(SLOT))
        .child(row_icon::icon(row.icon, color))
        .when_some(tooltip, |icon, tooltip| {
            icon.tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        })
}

/// How far a row's content is indented: a level per nesting (the density's step), the workspace row's disclosure
/// taking its first. With the workspace chevrons hidden (upstream's `reservesDisclosureColumn` false, #909) the
/// workspace row drops that strip and starts at the edge, and the nested rows shift left by it, stopping short of a
/// disclosure's width so a companion parent's still fits whole ahead of its glyph at either density. A top-level
/// session in a tree starts one disclosure in, so a parent's triangle fits inside its pill ahead of its glyph
/// (upstream's `rootBlockShift`): left of a workspace's sessions at the default density, level with them at the
/// compact density or while the chevrons are hidden. While a workspace glyph is hidden and no top-level session is a
/// parent, it starts under the first visible glyph of a workspace row ([`TopLevel::Aligned`], #1178).
pub(super) fn row_lead(row: &SidebarRow, look: &Look) -> f32 {
    let indent = look.metrics().nested_indent;
    let shift = if look.chevrons { 0.0 } else { indent - DISCLOSURE };
    #[expect(clippy::cast_precision_loss, reason = "a depth is at most 2")]
    let levels = row.depth() as f32;
    match row.kind {
        RowKind::Workspace { .. } if !look.chevrons => 0.0,
        RowKind::Workspace { .. } => indent,
        RowKind::Session { nested: false, .. } if look.flat || look.top_level == TopLevel::Aligned => 0.0,
        RowKind::Session { nested: false, .. } => DISCLOSURE + levels * indent,
        RowKind::Session { .. } => levels * indent - shift,
    }
}

/// Where a row's selection pill (and the search ring, the drop frame) starts: the row's edge in the flat lists, which
/// have no strip to leave room for, and farther out for a row whose first glyph sits at the edge of the tree
/// (upstream's `selectionMinX`).
pub(super) fn pill_left(row: &SidebarRow, look: &Look) -> f32 {
    if look.flat {
        return 0.0;
    }
    let at_the_edge = match (row.kind, row.group()) {
        (RowKind::Workspace { .. }, _) => false,
        (_, RowGroup::Parent { .. }) if !look.chevrons => true,
        _ => row.depth() == 0 && look.top_level != TopLevel::Inset,
    };
    if at_the_edge { EDGE_PILL_INSET_X } else { PILL_INSET_X }
}

/// A folded parent's companion marker (upstream's `companionMarker`): beside the parent's own status glyph, in the most
/// urgent hidden companion's status color, naming each one with its status.
fn companion_marker(row: &SidebarRow, lead: &CompanionStatus) -> impl IntoElement {
    let label = SharedString::from(companion_marker_label(&row.folded_attention));
    let ink = status_glyph::hsla(lead.look.rgb);
    let id = row.id;
    div()
        .id("companion-marker")
        .accessibility_id("companion-marker")
        .role(gpui_kit::Role::Image)
        .aria_label(label.clone())
        .debug_selector(move || format!("companion-marker:{id}"))
        .flex_none()
        .size(px(SLOT))
        .child(row_icon::icon(Glyph::CompanionStack, ink))
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
}

/// The marker's accessibility label and tooltip: `companions: <name> <status>, ...`, most urgent first.
pub(super) fn companion_marker_label(companions: &[CompanionStatus]) -> String {
    let named: Vec<String> = companions
        .iter()
        .map(|companion| format!("{} {}", companion.name, companion.look.status.wire_name()))
        .collect();
    format!("companions: {}", named.join(", "))
}

/// The unseen-notification badge: a red capsule with the count in white, a single digit a circle.
pub(super) fn badge(count: usize) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id("notify-badge")
        .debug_selector(|| "notify-badge".to_owned())
        .accessibility_id("notify-badge")
        // upstream's text whose value is the count; a label's text is its value (AccessKit's label from value)
        .role(gpui_kit::Role::Label)
        .aria_value(SharedString::from(badge_text(count)))
        .flex_none()
        .pl(px(BADGE_GAP))
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .h(px(BADGE_HEIGHT))
                .min_w(px(BADGE_HEIGHT))
                .px(px(BADGE_TEXT_ROOM / 2.0))
                .rounded(px(BADGE_HEIGHT / 2.0))
                .bg(color(BADGE_RED, 1.0))
                .text_color(gpui_kit::white())
                .text_size(px(BADGE_FONT_SIZE))
                .font_weight(FontWeight::BOLD)
                .child(badge_text(count)),
        )
}

/// The width of what trails a row's name: the gap, the hover "+", the companion marker, the status glyph and the
/// badge.
fn trailing_width(window: &Window, row: &SidebarRow, status: bool, add: bool) -> f32 {
    let mut width = GAP;
    if add {
        width += SLOT;
    }
    if !row.folded_attention.is_empty() {
        width += SLOT;
    }
    if status {
        width += SLOT;
    }
    if row.badge > 0 {
        let text = badge_text(row.badge);
        let bold = Font {
            weight: FontWeight::BOLD,
            ..window.text_style().font()
        };
        let capsule = (text_width(window, &text.into(), BADGE_FONT_SIZE, bold) + BADGE_TEXT_ROOM).max(BADGE_HEIGHT);
        width += capsule + BADGE_GAP;
    }
    width
}

impl Sidebar {
    /// The empty flagged view's hint over the list, taking the pointer only on its underlined Add Sessions… link,
    /// which opens Edit Flagged Sessions… through the keymap path, so its enablement is asked at the click (upstream's
    /// `installEmptyState`). A window's first click activates it as well on Linux: there is no first-mouse refusal to
    /// port.
    fn empty_hint(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let hint_color = color(self.look.colors.foreground, HINT_ALPHA);
        let link = div()
            .id("flagged-empty-add")
            .accessibility_id("flagged-empty-add")
            .role(gpui_kit::Role::Link)
            .aria_label(EMPTY_FLAGGED_ADD)
            .debug_selector(|| "flagged-empty-add".to_owned())
            .cursor_pointer()
            .underline()
            .child(EMPTY_FLAGGED_ADD)
            .on_click(cx.listener(|sidebar, _: &ClickEvent, _, _| sidebar.edit_flagged_sessions()));
        div()
            .absolute()
            .top(px(HINT_INSETS.0))
            .left(px(HINT_INSETS.1))
            .right(px(HINT_INSETS.1))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .text_color(hint_color)
            .child(div().text_center().truncate().child(EMPTY_FLAGGED))
            .child(link)
    }
}

impl Sidebar {
    /// The empty search's hint (`sidebar-search-empty`) and its Clear search link (`sidebar-search-empty-clear`).
    fn empty_search(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let hint = SharedString::from(empty_search_hint(self.context.search.as_deref().unwrap_or_default()));
        let link = div()
            .id("sidebar-search-empty-clear")
            .accessibility_id("sidebar-search-empty-clear")
            .role(gpui_kit::Role::Link)
            .aria_label(EMPTY_SEARCH_CLEAR)
            .debug_selector(|| "sidebar-search-empty-clear".to_owned())
            .cursor_pointer()
            .underline()
            .child(EMPTY_SEARCH_CLEAR)
            .on_click(cx.listener(|sidebar, _: &ClickEvent, window, cx| sidebar.clear_search(window, cx)));
        div()
            .absolute()
            .top(px(HINT_INSETS.0))
            .left(px(HINT_INSETS.1))
            .right(px(HINT_INSETS.1))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .text_color(color(self.look.colors.foreground, HINT_ALPHA))
            .child(
                div()
                    .id("sidebar-search-empty")
                    .accessibility_id("sidebar-search-empty")
                    .role(gpui_kit::Role::Status)
                    .aria_label(hint.clone())
                    .debug_selector(|| "sidebar-search-empty".to_owned())
                    .w_full()
                    .text_center()
                    .child(hint),
            )
            .child(link)
    }
}

/// The ring around the match the search field's Return opens, over the selection pill where the two meet.
fn cursor_ring(row: &SidebarRow, look: &Look) -> impl IntoElement {
    let inset_y = look.metrics().pill_inset_y;
    div()
        .debug_selector(|| "search-cursor".to_owned())
        .absolute()
        .left(px(pill_left(row, look)))
        .right(px(PILL_INSET_X))
        .top(px(inset_y))
        .bottom(px(inset_y))
        .rounded(px(PILL_RADIUS))
        .bg(color(look.colors.foreground, CURSOR_FILL))
        .border_1()
        .border_color(color(look.colors.foreground, CURSOR_LINE))
}

/// What a row drag shows under the pointer: the row's label on a pill in the sidebar's colors.
struct DragPreview {
    label: SharedString,
    look: Look,
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(2.))
            .rounded(px(PILL_RADIUS))
            .bg(self.look.pill(true))
            .text_color(self.look.text(false))
            .text_size(px(self.look.font_size))
            .whitespace_nowrap()
            .child(self.label.clone())
    }
}

/// Where the progress bar starts under `row`'s last line of text, from the row's top; the row keeps its height.
fn progress_top(row: &SidebarRow, look: Look, window: &Window) -> f32 {
    let height = look.row_height();
    let (text_end, row_end) = if row.info.is_empty() {
        let text = info::text_height(look.font_size, window);
        (f32::midpoint(height, text) - look.metrics().name_lift, height)
    } else {
        let line = info::line_height(look, window);
        (height - look.metrics().info_spacing + line, height + line)
    };
    (text_end + progress::TOP_GAP).min(row_end - progress::HEIGHT)
}

/// Hidden icons give both their slot and spacing to the name/info.
fn icon_width(row: &SidebarRow) -> f32 {
    if row.icon_visible { SLOT + GAP } else { 0. }
}

pub(super) fn name_tooltip(row: &SidebarRow, truncated: bool) -> Option<SharedString> {
    let progress = row.progress.map(|shown| shown.label());
    let parts: Vec<&str> = [
        truncated.then_some(row.label.as_str()),
        row.icon_tooltip.as_deref().filter(|_| !row.icon_visible),
        progress.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!parts.is_empty()).then(|| parts.join("\n").into())
}
