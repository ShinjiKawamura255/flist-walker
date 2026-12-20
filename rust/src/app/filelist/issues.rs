//! Compact settings diagnostics beside the loaded source. The details are
//! scoped to the same tab and generation as the background inspection.
use crate::indexer::auto::{Info, Problem};
use crate::ui_model::normalize_path_for_display;
use eframe::egui;
use std::path::Path;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Recheck,
    Copy,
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
    // This control immediately follows the wrapped Source label. Anchor to
    // the last line of visible glyphs, including platform font offsets.
    let layer = ui.layer_id();
    let ink = ui.ctx().graphics(|layers| {
        let list = layers.get(layer)?;
        let egui::Shape::Text(t) = &list.all_entries().last()?.shape else {
            return None;
        };
        let row = t.galley.rows.last()?;
        let bounds = row
            .visuals
            .mesh_bounds
            .translate(t.pos.to_vec2() + row.pos.to_vec2());
        (bounds.is_finite() && bounds.is_positive()).then_some(bounds)
    });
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
        let hot = response.hovered() || response.has_focus();
        let color = match (ui.visuals().dark_mode, hot) {
            (true, false) => egui::Color32::from_rgb(177, 150, 95),
            (true, true) => egui::Color32::from_rgb(236, 192, 99),
            (false, false) => egui::Color32::from_rgb(135, 92, 32),
            (false, true) => egui::Color32::from_rgb(107, 62, 8),
        };
        let r = (ui.text_style_height(&egui::TextStyle::Body) * 0.43).clamp(5., side * 0.34);
        let y = ink
            .filter(|b| rect.y_range().contains(b.center().y))
            .map_or(c.y, |b| b.center().y)
            .clamp(rect.top() + r, rect.bottom() - r);
        let c = egui::pos2(c.x, y);
        let outline = egui::Stroke::new(1.25, color);
        painter.add(egui::Shape::closed_line(
            vec![
                c + egui::vec2(0., -r * 0.9),
                c + egui::vec2(-r, r * 0.9),
                c + egui::vec2(r, r * 0.9),
            ],
            outline,
        ));
        painter.line_segment(
            [c - egui::vec2(0., r * 0.22), c + egui::vec2(0., r * 0.21)],
            outline,
        );
        painter.circle_filled(c + egui::vec2(0., r * 0.54), 0.8, color);
    }
    response
}

// Receipts and Copy details keep the OS message verbatim. Interpret only
// the numeric suffix written by std::io::Error, including older receipts.
fn scan_heading(reason: &str, count: usize) -> String {
    use std::io::{Error, ErrorKind};
    let Some((message, code)) = reason
        .strip_suffix(')')
        .and_then(|s| s.rsplit_once(" (os error "))
        .and_then(|(msg, code)| Some((msg, code.parse::<i32>().ok()?)))
    else {
        return format!("{reason} ({count})");
    };
    let label = match Error::from_raw_os_error(code).kind() {
        ErrorKind::PermissionDenied => "Access denied",
        ErrorKind::NotFound => "File not found",
        ErrorKind::NotADirectory => "Not a directory",
        ErrorKind::TimedOut => "Operation timed out",
        ErrorKind::InvalidData => "Invalid data",
        _ => "File system error",
    };
    // A nested list failure names the affected list before the OS message.
    let context = message
        .split_once(": ")
        .filter(|(s, _)| s.starts_with("Cannot read ") || s.starts_with("Cannot identify "))
        .map_or("", |(s, _)| &message[..s.len() + 2]);
    format!("{context}{label} ({count})")
}

pub(super) fn scan_details(ui: &mut egui::Ui, info: &Info) -> bool {
    let report = &info.warnings;
    if report.is_empty() {
        return false;
    }
    ui.label(format!(
        "{} scan warnings. {}",
        report.len(),
        report.summary(info.full_scan)
    ));
    let copy = ui.button("Copy details").clicked();
    let id = ui.make_persistent_id(("scan-warnings", info.partial_at, info.modified));
    if report.len() <= 8 {
        for i in 0..report.group_count() {
            let (reason, range) = report.group(i);
            egui::CollapsingHeader::new(scan_heading(reason, range.len()))
                .id_salt(id.with(i))
                .default_open(true)
                .show(ui, |ui| {
                    for n in range {
                        ui.add(egui::Label::new(report.path(n)).wrap());
                    }
                });
        }
    } else {
        // A single expanded group leaves the visible row -> path mapping O(1),
        // even with one distinct reason for every path.
        let open = ui
            .data(|d| d.get_temp::<usize>(id))
            .filter(|i| *i < report.group_count());
        let count = open.map_or(0, |i| report.group(i).1.len());
        let height = ui
            .spacing()
            .interact_size
            .y
            .max(ui.text_style_height(&egui::TextStyle::Body));
        egui::ScrollArea::vertical()
            .id_salt(id.with("rows"))
            .max_height(145.)
            .show_rows(ui, height, report.group_count() + count, |ui, visible| {
                let width = ui.available_width();
                for row in visible {
                    if let Some(i) = open.filter(|&i| row > i && row <= i + count) {
                        let path = report.path(report.group(i).1.start + row - i - 1);
                        ui.add_sized(
                            [width, height],
                            egui::Label::new(path).truncate().halign(egui::Align::Min),
                        )
                        .on_hover_text(path);
                        continue;
                    }
                    let i = if open.is_some_and(|i| row > i) {
                        row - count
                    } else {
                        row
                    };
                    let (reason, range) = report.group(i);
                    let expanded = open == Some(i);
                    let arrow = if expanded { "▼" } else { "▶" };
                    let title = format!("{arrow} {}", scan_heading(reason, range.len()));
                    let button = egui::Button::new(&title).truncate().frame(false);
                    if ui
                        .add_sized([width, height], button)
                        .on_hover_text(&title)
                        .clicked()
                    {
                        ui.data_mut(|d| {
                            if expanded {
                                d.remove::<usize>(id)
                            } else {
                                d.insert_temp(id, i);
                            }
                        });
                    }
                }
            });
    }
    copy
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
                    if scan_details(ui, info) {
                        choice = Some(Choice::Copy);
                    }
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
                if ui.button("Close").clicked()
                    || matches!(choice, Some(Choice::Recheck | Choice::Refresh))
                {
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

#[cfg(test)]
mod warning_tests {
    use super::tests::{click, text_rect};
    use super::*;
    use crate::indexer::auto::{Warning, Warnings};
    fn many(n: usize) -> Info {
        Info {
            warnings: Warnings::collect(
                (0..n)
                    .map(|i| Warning {
                        path: format!("shared/{i:06}/{}", "x".repeat(185)),
                        reason: "Access denied".into(),
                    })
                    .collect(),
            )
            .unwrap(),
            ..Default::default()
        }
    }

    #[test]
    fn tc_241_scan_heading_preserves_context_and_non_os_reasons() {
        assert_eq!(
            scan_heading(
                "Cannot read FileList.txt: 指定されたファイルが見つかりません。 (os error 2)",
                1
            ),
            "Cannot read FileList.txt: File not found (1)"
        );
        assert_eq!(
            scan_heading("Invalid child list", 2),
            "Invalid child list (2)"
        );
        assert_eq!(
            scan_heading("未知のエラー (os error 987654)", 3),
            "File system error (3)"
        );
    }

    #[test]
    fn tc_241_scan_warning_headings_are_english_and_copy_preserves_os_details() {
        #[cfg(windows)]
        let denied = 5;
        #[cfg(not(windows))]
        let denied = 13;
        let original = format!("アクセスが拒否されました。 (os error {denied})");
        for n in [4, 12] {
            let info = Info {
                warnings: Warnings::collect(
                    (0..n)
                        .map(|i| Warning {
                            path: format!("資料/{i}"),
                            reason: original.clone(),
                        })
                        .collect(),
                )
                .unwrap(),
                ..Default::default()
            };
            let ctx = egui::Context::default();
            let output = ctx.run_ui(Default::default(), |ui| {
                scan_details(ui, &info);
            });
            assert!(text_rect(&output.shapes, &format!("Access denied ({n})")).is_some());
            assert!(text_rect(&output.shapes, "os error").is_none());
            assert!(text_rect(&output.shapes, "アクセス").is_none());
            assert!(text_rect(&output.shapes, "Copy details").is_some());
            let details = info.warnings.copy_text();
            assert_eq!(details.lines().count(), n);
            assert!(details.contains(&format!("資料/0 — {original}")));
        }
    }

    #[test]
    fn tc_239_warning_outline_follows_source_ink() {
        for dark in [true, false] {
            for scale in [1., 1.25, 2.] {
                let ctx = egui::Context::default();
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                ctx.set_pixels_per_point(scale);
                let info = many(4);
                let mut rect = egui::Rect::NOTHING;
                let output = ctx.run_ui(Default::default(), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.add(
                            egui::Label::new("Source: FileList (FileList.txt) · Loaded 1 min ago")
                                .wrap(),
                        );
                        rect = icon(ui, &info).rect;
                    });
                });
                let ink = output
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text().starts_with("Source:") => {
                            Some(t.pos.y + t.galley.mesh_bounds.center().y)
                        }
                        _ => None,
                    })
                    .unwrap();
                let p = output
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Path(p) if p.points.len() == 3 => Some(p),
                        _ => None,
                    })
                    .unwrap();
                assert_eq!(p.fill, egui::Color32::TRANSPARENT);
                let bounds = egui::Rect::from_points(&p.points);
                assert!(
                    (bounds.center().y - ink).abs() * scale <= 1.,
                    "{bounds:?} {ink}"
                );
                assert!(rect.width() >= 20. && bounds.width() <= 14.);
            }
        }
    }

    #[test]
    fn tc_241_warning_groups_are_collapsed_and_only_visible_paths_are_drawn() {
        run_frames(1_000, 3);
    }

    #[test]
    #[ignore = "measure warning UI under release optimizations"]
    fn perf_warning_frames() {
        for n in [1000, 10000, 100000] {
            run_frames(n, 100);
        }
    }

    fn run_frames(n: usize, frames: usize) {
        let info = many(n);
        let ctx = egui::Context::default();
        let frame = |events| {
            ctx.run_ui(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(360., 340.),
                    )),
                    ..Default::default()
                },
                |ui| {
                    scan_details(ui, &info);
                },
            )
            .shapes
        };
        let collapsed = frame(vec![]);
        let group = text_rect(&collapsed, &format!("Access denied ({n})"))
            .unwrap()
            .center();
        assert!(text_rect(&collapsed, "shared/").is_none());
        frame(click(group));
        let mut samples = Vec::new();
        for _ in 0..frames {
            let start = std::time::Instant::now();
            let shapes = frame(vec![]);
            samples.push(start.elapsed());
            assert!(text_rect(&shapes, "shared/").is_some());
            assert!(shapes.len() < 150, "rendered {} shapes", shapes.len());
        }
        samples.sort();
        eprintln!(
            "warning-frames count={n} median={:?} p95={:?}",
            samples[frames / 2],
            samples[frames * 95 / 100]
        );
    }
}
