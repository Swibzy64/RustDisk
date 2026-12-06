use std::path::{Path, PathBuf};

use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};

use crate::scanner::{file_name, human_size, Child, ScanResult};

pub enum TreemapAction {
    Highlight(PathBuf, u64, bool),
    Enter(PathBuf),
    Open(PathBuf),
    CopyPath(PathBuf),
    Delete(PathBuf, u64, bool),
}

struct Tile<'a> {
    child: Option<&'a Child>,
    label: String,
    size: u64,
    is_dir: bool,
    color: Color32,
}

const FOLDER_PALETTE: [Color32; 8] = [
    Color32::from_rgb(56, 114, 184),
    Color32::from_rgb(48, 146, 126),
    Color32::from_rgb(138, 92, 168),
    Color32::from_rgb(186, 116, 56),
    Color32::from_rgb(76, 134, 178),
    Color32::from_rgb(104, 152, 76),
    Color32::from_rgb(168, 84, 102),
    Color32::from_rgb(66, 148, 162),
];

fn color_for_tile(index: usize, child: &Child) -> Color32 {
    if child.is_dir {
        return FOLDER_PALETTE[index % FOLDER_PALETTE.len()];
    }
    let ext = child
        .path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    if ext.eq_ignore_ascii_case("mp4")
        || ext.eq_ignore_ascii_case("mkv")
        || ext.eq_ignore_ascii_case("avi")
        || ext.eq_ignore_ascii_case("mov")
        || ext.eq_ignore_ascii_case("webm")
    {
        Color32::from_rgb(142, 76, 118)
    } else if ext.eq_ignore_ascii_case("zip")
        || ext.eq_ignore_ascii_case("7z")
        || ext.eq_ignore_ascii_case("rar")
        || ext.eq_ignore_ascii_case("iso")
        || ext.eq_ignore_ascii_case("tar")
        || ext.eq_ignore_ascii_case("gz")
    {
        Color32::from_rgb(148, 102, 54)
    } else if ext.eq_ignore_ascii_case("exe")
        || ext.eq_ignore_ascii_case("dll")
        || ext.eq_ignore_ascii_case("msi")
        || ext.eq_ignore_ascii_case("sys")
    {
        Color32::from_rgb(66, 102, 138)
    } else {
        let base = FOLDER_PALETTE[index % FOLDER_PALETTE.len()];
        Color32::from_rgb(
            (base.r() as u16 * 7 / 10) as u8,
            (base.g() as u16 * 7 / 10) as u8,
            (base.b() as u16 * 7 / 10) as u8,
        )
    }
}

/// Computes a squarified treemap layout (Bruls, Huizing, van Wijk) for `values`
/// sorted descending, returning one `Rect` per entry in `values`.
pub fn layout_squarified(area: Rect, values: &[f64], out: &mut Vec<Rect>) {
    out.clear();
    if values.is_empty() {
        return;
    }

    let total: f64 = values.iter().copied().filter(|v| *v > 0.0).sum();
    let area_px = (area.width().max(0.0) as f64) * (area.height().max(0.0) as f64);
    if total <= 0.0 || area_px <= 0.0 {
        out.resize(values.len(), Rect::NOTHING);
        return;
    }

    let scale = area_px / total;
    let scaled: Vec<f64> = values.iter().map(|v| (v * scale).max(0.0)).collect();

    out.resize(values.len(), Rect::NOTHING);
    squarify_slice(area, &scaled, 0, out);
}

fn worst_ratio(row: &[f64], short_side: f64) -> f64 {
    if row.is_empty() || short_side <= 0.0 {
        return f64::INFINITY;
    }
    let sum: f64 = row.iter().sum();
    if sum <= 0.0 {
        return f64::INFINITY;
    }
    let s2 = sum * sum;
    let w2 = short_side * short_side;
    let mut worst = 0.0f64;
    for &r in row {
        if r <= 0.0 {
            continue;
        }
        let ratio = (w2 * r / s2).max(s2 / (w2 * r));
        if ratio > worst {
            worst = ratio;
        }
    }
    worst
}

fn squarify_slice(mut rect: Rect, areas: &[f64], offset: usize, out: &mut [Rect]) {
    let mut start = 0usize;
    while start < areas.len() {
        if rect.width() <= 0.5 || rect.height() <= 0.5 {
            break;
        }
        let horizontal = rect.width() >= rect.height();
        let short_side = if horizontal {
            rect.height() as f64
        } else {
            rect.width() as f64
        };

        let mut end = start + 1;
        let mut best = worst_ratio(&areas[start..end], short_side);
        while end < areas.len() {
            let next_worst = worst_ratio(&areas[start..=end], short_side);
            if next_worst <= best {
                best = next_worst;
                end += 1;
            } else {
                break;
            }
        }

        let row = &areas[start..end];
        let row_sum: f64 = row.iter().sum();
        let row_thickness = if short_side > 0.0 {
            (row_sum / short_side) as f32
        } else {
            0.0
        };

        if horizontal {
            let strip_w = row_thickness.min(rect.width());
            let mut y = rect.top();
            for (i, &item_area) in row.iter().enumerate() {
                let h = if i + 1 == row.len() {
                    (rect.bottom() - y).max(0.0)
                } else if row_sum > 0.0 {
                    ((item_area / row_sum) as f32 * rect.height()).max(0.0)
                } else {
                    0.0
                };
                out[offset + start + i] =
                    Rect::from_min_size(Pos2::new(rect.left(), y), Vec2::new(strip_w, h));
                y += h;
            }
            rect.min.x = (rect.min.x + strip_w).min(rect.max.x);
        } else {
            let strip_h = row_thickness.min(rect.height());
            let mut x = rect.left();
            for (i, &item_area) in row.iter().enumerate() {
                let w = if i + 1 == row.len() {
                    (rect.right() - x).max(0.0)
                } else if row_sum > 0.0 {
                    ((item_area / row_sum) as f32 * rect.width()).max(0.0)
                } else {
                    0.0
                };
                out[offset + start + i] =
                    Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(w, strip_h));
                x += w;
            }
            rect.min.y = (rect.min.y + strip_h).min(rect.max.y);
        }

        start = end;
    }
}

pub fn draw_treemap(
    ui: &mut egui::Ui,
    result: &ScanResult,
    dir: &Path,
    highlighted: Option<&Path>,
) -> Option<TreemapAction> {
    let Some(children) = result.children.get(dir) else {
        ui.centered_and_justified(|ui| {
            ui.weak("Nothing here.");
        });
        return None;
    };

    let non_zero_count = children.iter().take_while(|c| c.size > 0).count();
    if non_zero_count == 0 {
        ui.centered_and_justified(|ui| {
            ui.weak("Empty folder (0 B).");
        });
        return None;
    }

    let total: u64 = children[..non_zero_count].iter().map(|c| c.size).sum();
    if total == 0 {
        return None;
    }

    // Cap individual blocks at 240 and aggregate tiny trailing items (< 0.08% of total)
    // so directories with tens of thousands of tiny files stay 60fps smooth.
    const MAX_TILES: usize = 240;
    let min_tile_bytes = (total / 1250).max(1);
    let mut tiles: Vec<Tile<'_>> = Vec::with_capacity(MAX_TILES + 1);
    let mut other_bytes: u64 = 0;
    let mut other_count: usize = 0;

    for (index, child) in children[..non_zero_count].iter().enumerate() {
        if tiles.len() < MAX_TILES && (tiles.len() < 32 || child.size >= min_tile_bytes) {
            let label = if child.is_dir {
                format!("{}/", file_name(&child.path))
            } else {
                file_name(&child.path)
            };
            tiles.push(Tile {
                child: Some(child),
                label,
                size: child.size,
                is_dir: child.is_dir,
                color: color_for_tile(index, child),
            });
        } else {
            other_bytes += child.size;
            other_count += 1;
        }
    }

    if other_count > 0 && other_bytes > 0 {
        tiles.push(Tile {
            child: None,
            label: format!("{other_count} smaller items"),
            size: other_bytes,
            is_dir: false,
            color: Color32::from_rgb(64, 68, 78),
        });
    }

    let available = ui.available_size();
    let (response, painter) = ui.allocate_painter(available, Sense::click());
    let area = response.rect;

    painter.rect_filled(area, CornerRadius::same(4), Color32::from_rgb(20, 22, 28));

    let values: Vec<f64> = tiles.iter().map(|t| t.size as f64).collect();
    let mut rects = Vec::with_capacity(values.len());
    layout_squarified(area.shrink(2.0), &values, &mut rects);

    let hover_pos = response.hover_pos();
    let mut hovered_idx: Option<usize> = None;
    let mut action: Option<TreemapAction> = None;

    for (index, rect) in rects.iter().enumerate() {
        if rect.width() < 1.5 || rect.height() < 1.5 {
            continue;
        }
        let tile = &tiles[index];
        let inset = rect.shrink(0.5);
        let is_hovered = hover_pos.is_some_and(|p| inset.contains(p));
        if is_hovered {
            hovered_idx = Some(index);
        }
        let is_selected = highlighted
            .zip(tile.child)
            .is_some_and(|(hl, child)| hl == child.path);

        let fill = if is_hovered {
            Color32::from_rgb(
                tile.color.r().saturating_add(24),
                tile.color.g().saturating_add(24),
                tile.color.b().saturating_add(24),
            )
        } else {
            tile.color
        };

        painter.rect_filled(inset, CornerRadius::same(2), fill);

        if is_selected {
            painter.rect_stroke(
                inset,
                CornerRadius::same(2),
                Stroke::new(2.0, Color32::from_rgb(255, 220, 110)),
                StrokeKind::Inside,
            );
        } else if is_hovered {
            painter.rect_stroke(
                inset,
                CornerRadius::same(2),
                Stroke::new(1.5, Color32::WHITE),
                StrokeKind::Inside,
            );
        } else {
            painter.rect_stroke(
                inset,
                CornerRadius::same(2),
                Stroke::new(1.0, Color32::from_black_alpha(110)),
                StrokeKind::Inside,
            );
        }

        if inset.width() > 46.0 && inset.height() > 18.0 {
            let chars = ((inset.width() - 8.0) / 6.8).max(1.0) as usize;
            let text_clip = painter.with_clip_rect(inset.shrink(2.0));
            text_clip.text(
                inset.left_top() + Vec2::new(5.0, 3.0),
                Align2::LEFT_TOP,
                truncate_label(&tile.label, chars),
                FontId::proportional(11.5),
                Color32::WHITE,
            );
            if inset.height() > 34.0 {
                text_clip.text(
                    inset.left_top() + Vec2::new(5.0, 18.0),
                    Align2::LEFT_TOP,
                    format!(
                        "{} · {:.1}%",
                        human_size(tile.size),
                        tile.size as f32 / total as f32 * 100.0
                    ),
                    FontId::proportional(10.0),
                    Color32::from_white_alpha(215),
                );
            }
        }
    }

    if let Some(idx) = hovered_idx {
        let tile = &tiles[idx];
        let pct = tile.size as f32 / total as f32 * 100.0;
        let kind = if tile.child.is_none() {
            "grouped tail"
        } else if tile.is_dir {
            "Folder — double-click to open"
        } else {
            "File — double-click to reveal"
        };

        response.clone().on_hover_ui_at_pointer(|ui| {
            ui.strong(&tile.label);
            ui.label(format!("{} ({pct:.2}%)", human_size(tile.size)));
            ui.weak(kind);
        });

        if let Some(child) = tile.child {
            if response.secondary_clicked() {
                let id = response.id.with("ctx_target");
                ui.data_mut(|d| {
                    d.insert_temp(id, (child.path.clone(), child.size, child.is_dir));
                });
            }
            if response.double_clicked() {
                if child.is_dir {
                    action = Some(TreemapAction::Enter(child.path.clone()));
                } else {
                    action = Some(TreemapAction::Open(child.path.clone()));
                }
            } else if response.clicked() {
                action = Some(TreemapAction::Highlight(
                    child.path.clone(),
                    child.size,
                    child.is_dir,
                ));
            }
        } else if response.secondary_clicked() {
            let id = response.id.with("ctx_target");
            ui.data_mut(|d| {
                d.remove::<(PathBuf, u64, bool)>(id);
            });
        }
    }

    let ctx_id = response.id.with("ctx_target");
    let ctx_target: Option<(PathBuf, u64, bool)> = ui.data(|d| d.get_temp(ctx_id));
    if let Some((path, size, is_dir)) = ctx_target {
        response.context_menu(|ui| {
            ui.weak(file_name(&path));
            ui.separator();
            if is_dir && ui.button("Open folder").clicked() {
                action = Some(TreemapAction::Enter(path.clone()));
                ui.close();
            }
            if ui.button("Reveal in Explorer").clicked() {
                action = Some(TreemapAction::Open(path.clone()));
                ui.close();
            }
            if ui.button("Copy path").clicked() {
                action = Some(TreemapAction::CopyPath(path.clone()));
                ui.close();
            }
            ui.separator();
            if ui
                .button(egui::RichText::new("Delete to Recycle Bin").color(Color32::LIGHT_RED))
                .clicked()
            {
                action = Some(TreemapAction::Delete(path.clone(), size, is_dir));
                ui.close();
            }
        });
    }

    action
}

pub fn truncate_label(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let kept: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{kept}…")
}
