//! Compact settings diagnostics beside the loaded source. The details are
//! scoped to the same tab and generation as the background inspection.
use crate::indexer::auto::{Info, Problem};
use crate::ui_model::normalize_path_for_display;
use eframe::egui;
use std::path::Path;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Recheck,
    Refresh,
}

fn title(info: &Info) -> &'static str {
    if info.paused {
        "FileList update error"
    } else if !info.warnings.is_empty() {
        "FileList scan warning"
    } else {
        "FileList settings warning"
    }
}

fn status(info: &Info) -> &'static str {
    if info.paused {
        "Automatic updates are paused."
    } else if !info.enabled {
        "Automatic updates are off."
    } else if !info.approved {
        "Automatic updates are off on this PC."
    } else {
        "Automatic updates remain enabled."
    }
}

fn explain(ui: &mut egui::Ui, problem: &Problem, brief: bool) {
    if let Some(n) = problem.line {
        let text = if brief && problem.text.chars().count() > 90 {
            format!("{}...", problem.text.chars().take(90).collect::<String>())
        } else {
            problem.text.clone()
        };
        ui.monospace(format!("Line {n}: {text}"));
    }
    ui.label(egui::RichText::new(problem.reason).strong());
    ui.label(problem.fix);
}

fn icon(ui: &mut egui::Ui, info: &Info) -> egui::Response {
    let side = ui.spacing().interact_size.y.max(20.);
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, title(info)));
    let painter = ui.painter();
    if response.hovered() || response.has_focus() {
        painter.rect_filled(rect, 3., ui.visuals().widgets.hovered.bg_fill);
    }
    let c = rect.center();
    let r = side * 0.4;
    let mark = egui::Stroke::new(1.8, egui::Color32::BLACK);
    if info.paused {
        painter.circle_filled(c, r, egui::Color32::from_rgb(255, 103, 99));
        for sign in [-1., 1.] {
            let d = egui::vec2(0.43 * r, sign * 0.43 * r);
            painter.line_segment([c - d, c + d], mark);
        }
    } else {
        let corners = vec![
            c + egui::vec2(0., -r),
            c + egui::vec2(-r, r * 0.85),
            c + egui::vec2(r, r * 0.85),
        ];
        painter.add(egui::Shape::convex_polygon(
            corners,
            egui::Color32::from_rgb(250, 190, 50),
            egui::Stroke::NONE,
        ));
        painter.line_segment(
            [c - egui::vec2(0., r * 0.35), c + egui::vec2(0., r * 0.2)],
            mark,
        );
        painter.circle_filled(c + egui::vec2(0., r * 0.53), 1., egui::Color32::BLACK);
    }
    response
}

pub(super) fn scan_details(ui: &mut egui::Ui, info: &Info) {
    if info.warnings.is_empty() {
        return;
    }
    ui.label(format!(
        "{} scan warnings. Previous entries retained where available.",
        info.warnings.len()
    ));
    if ui.button("Copy details").clicked() {
        ui.ctx().copy_text(
            info.warnings
                .iter()
                .map(|w| format!("{} — {}", w.path, w.reason))
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    for w in &info.warnings {
        ui.label(format!("{} — {}", w.path, w.reason));
    }
}

pub(super) fn show(
    ui: &mut egui::Ui,
    id: egui::Id,
    path: &Path,
    info: &Info,
    changed: bool,
) -> Option<Choice> {
    let first = info
        .problems
        .iter()
        .find(|p| p.error)
        .or_else(|| info.problems.first());
    if first.is_none() && info.warnings.is_empty() {
        egui::Popup::close_id(ui.ctx(), id);
        return None;
    };
    let response = icon(ui, info);
    if response.clicked() {
        egui::Popup::toggle_id(ui.ctx(), id);
    }
    if !egui::Popup::is_id_open(ui.ctx(), id) {
        response.on_hover_ui(|ui| {
            ui.set_max_width(330.);
            ui.strong(title(info));
            if let Some(first) = first {
                explain(ui, first, true);
            } else {
                ui.label(format!(
                    "{} scan warnings. Click to view unreadable paths.",
                    info.warnings.len()
                ));
            }
            ui.label(status(info));
            ui.label("Click for details.");
        });
        return None;
    }
    let mut choice = None;
    let width = (ui.ctx().content_rect().width() - 40.).clamp(130., 380.);
    egui::Popup::from_response(&response)
        .id(id)
        .open_memory(None)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(width)
        .show(|ui| {
            ui.set_max_width(width);
            ui.strong(title(info));
            ui.label(status(info));
            let height = (ui.ctx().content_rect().height() * 0.38).min(280.);
            egui::ScrollArea::vertical()
                .max_height(height)
                .show(ui, |ui| {
                    ui.label(egui::RichText::new(normalize_path_for_display(path)).weak());
                    scan_details(ui, info);
                    for problem in &info.problems {
                        ui.separator();
                        explain(ui, problem, false);
                    }
                });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Recheck").clicked() {
                    choice = Some(Choice::Recheck);
                }
                if changed && ui.button("Refresh Index").clicked() {
                    choice = Some(Choice::Refresh);
                }
                if ui.button("Close").clicked() || choice.is_some() {
                    egui::Popup::close_id(ui.ctx(), id);
                }
            });
        });
    choice
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use egui::{Event, PointerButton, Pos2, Rect, Shape};
    pub(in crate::app::filelist) fn text_rect(
        shapes: &[egui::epaint::ClippedShape],
        label: &str,
    ) -> Option<Rect> {
        fn find(s: &Shape, label: &str) -> Option<Rect> {
            match s {
                Shape::Text(t) if t.galley.text().contains(label) => {
                    Some(t.galley.rect.translate(t.pos.to_vec2()))
                }
                Shape::Vec(v) => v.iter().find_map(|s| find(s, label)),
                _ => None,
            }
        }
        shapes.iter().find_map(|s| find(&s.shape, label))
    }

    pub(in crate::app::filelist) fn click(pos: Pos2) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            },
        ]
    }

    #[test]
    fn tc_239_icon_hover_click_recheck_and_close() {
        for error in [true, false] {
            let ctx = egui::Context::default();
            let id = egui::Id::new("settings-test");
            let info = Info {
                enabled: !error,
                paused: error,
                approved: true,
                problems: vec![Problem {
                    line: Some(2),
                    text: "#@FlistWalker UpdateInterval=0h".into(),
                    reason: if error {
                        "Invalid UpdateInterval."
                    } else {
                        "Unknown setting."
                    },
                    fix: "Check the spelling.",
                    error,
                }],
                ..Default::default()
            };
            let mut time = 0.0;
            let mut frame = |events: Vec<Event>, data: &Info| {
                time += 1.0;
                let mut choice = None;
                let mut rect = Rect::NOTHING;
                let output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(490., 400.))),
                        time: Some(time),
                        events,
                        focused: true,
                        ..Default::default()
                    },
                    |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Source: FileList.txt");
                            let group = ui.scope(|ui| {
                                choice = show(ui, id, Path::new("資料/FileList.txt"), data, true);
                            });
                            rect = group.response.rect;
                        });
                    },
                );
                (output.shapes, rect, choice)
            };
            frame(vec![], &info);
            let (shapes, rect, _) = frame(vec![], &info);
            assert!(text_rect(&shapes, title(&info)).is_none());
            assert!(rect.width() >= 18. && rect.width() < 36., "{rect:?}");
            let pos = rect.center();
            frame(vec![Event::PointerMoved(pos)], &info);
            frame(vec![], &info);
            let (hover, _, _) = frame(vec![], &info);
            assert!(text_rect(&hover, "Click for details.").is_some());
            assert!(text_rect(&hover, "Line 2:").is_some());
            for button in ["Close", "Recheck"] {
                frame(click(pos), &info);
                frame(vec![], &info);
                let (popup, _, _) = frame(vec![], &info);
                for label in [
                    title(&info),
                    status(&info),
                    "資料/FileList.txt",
                    "Line 2:",
                    "Check the spelling.",
                    "Recheck",
                    "Close",
                ] {
                    assert!(text_rect(&popup, label).is_some(), "Missing {label}");
                }
                let target = text_rect(&popup, button).unwrap().center();
                frame(vec![Event::PointerMoved(target)], &info);
                let (_, _, choice) = frame(click(target), &info);
                assert_eq!(choice, (button == "Recheck").then_some(Choice::Recheck));
                assert!(!egui::Popup::is_id_open(&ctx, id));
                frame(vec![Event::PointerMoved(pos)], &info);
            }
            let (_, empty, _) = frame(vec![], &Info::default());
            assert!(empty.width() < 2.);
        }
    }
}
