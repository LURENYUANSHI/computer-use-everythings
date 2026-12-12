use std::path::Path;

use anyhow::{anyhow, Context, Result};
use calamine::{open_workbook_auto, Reader};
use serde::{Deserialize, Serialize};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use tokio::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CellWrite {
    /// A1-style cell reference (e.g. `"A1"`, `"C5"`).
    pub cell: String,
    /// Literal text or numeric string to write (e.g. `"Revenue"` or `"4200.5"`).
    #[serde(default)]
    pub value: Option<String>,
    /// Excel formula without leading `=` (or with `=`, normalized automatically), e.g. `"SUM(B2:B10)"`.
    #[serde(default)]
    pub formula: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkbookReadResult {
    pub path: String,
    pub sheet_names: Vec<String>,
    pub active_sheet: String,
    pub total_rows: usize,
    pub total_cols: usize,
    pub truncated: bool,
    pub rows: Vec<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkbookWriteResult {
    pub path: String,
    pub sheet: String,
    pub written_cells: usize,
    pub created_new_file: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveExcelResult {
    pub platform: String,
    pub action: String,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

/// L1 Offline Lock-Free Excel reader powered by `calamine`.
/// Supports `.xlsx`, `.xlsm`, `.xls`, and `.ods` without opening Excel or stealing focus.
pub async fn read_workbook_offline(
    path: String,
    sheet: Option<String>,
    max_rows: usize,
) -> Result<WorkbookReadResult> {
    tokio::task::spawn_blocking(move || {
        let p = Path::new(&path);
        if !p.exists() {
            return Err(anyhow!("workbook not found: {path}"));
        }

        let mut workbook =
            open_workbook_auto(p).with_context(|| format!("failed to open workbook `{path}`"))?;
        let sheet_names = workbook.sheet_names().to_vec();
        if sheet_names.is_empty() {
            return Err(anyhow!("workbook `{path}` contains no sheets"));
        }

        let target_sheet = match sheet {
            Some(ref s) if !s.is_empty() => {
                if !sheet_names.iter().any(|n| n == s) {
                    return Err(anyhow!(
                        "sheet `{s}` not found; available sheets: {:?}",
                        sheet_names
                    ));
                }
                s.clone()
            }
            _ => sheet_names[0].clone(),
        };

        let range = workbook
            .worksheet_range(&target_sheet)
            .with_context(|| format!("failed to read sheet `{target_sheet}`"))?;
        let formula_range = workbook.worksheet_formula(&target_sheet).ok();

        let (v_rows, v_cols) = range.get_size();
        let (v_start_r, v_start_c) = range.start().unwrap_or((0, 0));
        let (f_end_r, f_end_c) = formula_range
            .as_ref()
            .and_then(|fr| fr.end())
            .map(|(r, c)| (r as usize + 1, c as usize + 1))
            .unwrap_or((0, 0));

        let total_rows = ((v_start_r as usize) + v_rows).max(f_end_r);
        let total_cols = ((v_start_c as usize) + v_cols).max(f_end_c);
        let limit = max_rows.clamp(1, 2000);
        let truncated = total_rows > limit;

        let mut rows = Vec::with_capacity(total_rows.min(limit));
        for abs_r in 0..total_rows.min(limit) {
            let mut cells = Vec::with_capacity(total_cols);
            for abs_c in 0..total_cols {
                let mut val = range
                    .get_value((abs_r as u32, abs_c as u32))
                    .map(|c| c.to_string())
                    .unwrap_or_default();
                if val.is_empty() {
                    if let Some(ref fr) = formula_range {
                        if let Some(f) = fr.get_value((abs_r as u32, abs_c as u32)) {
                            if !f.is_empty() {
                                val = format!("={}", f.trim_start_matches('='));
                            }
                        }
                    }
                }
                cells.push(val);
            }
            rows.push(cells);
        }

        Ok(WorkbookReadResult {
            path,
            sheet_names,
            active_sheet: target_sheet,
            total_rows,
            total_cols,
            truncated,
            rows,
        })
    })
    .await
    .map_err(|e| anyhow!("blocking excel read failed: {e}"))?
}

/// L1 Offline Lock-Free `.xlsx` writer powered by `umya-spreadsheet`.
/// Creates or updates cells and formulas without launching Microsoft Excel.
pub async fn write_workbook_offline(
    path: String,
    sheet_name: Option<String>,
    cells: Vec<CellWrite>,
    create_if_missing: bool,
) -> Result<WorkbookWriteResult> {
    tokio::task::spawn_blocking(move || {
        let p = Path::new(&path);
        let created_new_file = !p.exists();
        let mut book = if p.exists() {
            umya_spreadsheet::reader::xlsx::read(p)
                .with_context(|| format!("failed to read `{path}` for editing"))?
        } else if create_if_missing {
            if let Some(parent) = p.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            umya_spreadsheet::new_file()
        } else {
            return Err(anyhow!(
                "workbook `{path}` does not exist (set create_if_missing=true to create it)"
            ));
        };

        let target_sheet = sheet_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                book.sheet_collection()
                    .first()
                    .map(|s| s.name().to_string())
                    .unwrap_or_else(|| "Sheet1".to_string())
            });

        if book.sheet_by_name(&target_sheet).is_err() {
            if created_new_file && book.sheet_count() == 1 {
                if let Ok(first) = book.sheet_mut(0) {
                    first.set_name(target_sheet.clone());
                }
            } else {
                book.new_sheet(&target_sheet)
                    .map_err(|e| anyhow!("failed to create sheet `{target_sheet}`: {e}"))?;
            }
        }

        let ws = book
            .sheet_by_name_mut(&target_sheet)
            .map_err(|e| anyhow!("sheet `{target_sheet}` not accessible: {e}"))?;

        let mut written = 0usize;
        for cw in &cells {
            let coord = cw.cell.trim().to_uppercase();
            if coord.is_empty() {
                continue;
            }
            let cell = ws.cell_mut(coord.as_str());
            if let Some(ref formula) = cw.formula {
                let clean = formula.trim().trim_start_matches('=');
                cell.set_formula(clean);
                written += 1;
            } else if let Some(ref val) = cw.value {
                cell.set_value(val);
                written += 1;
            }
        }

        umya_spreadsheet::writer::xlsx::write(&book, p)
            .with_context(|| format!("failed to save `{path}`"))?;

        Ok(WorkbookWriteResult {
            path,
            sheet: target_sheet,
            written_cells: written,
            created_new_file,
        })
    })
    .await
    .map_err(|e| anyhow!("blocking excel write failed: {e}"))?
}

/// L1/L2 Live Excel process automation (Tier-2 per-app serialized):
/// - macOS: Microsoft Excel via AppleScript/osascript (no focus hijack)
/// - Windows: Microsoft Excel via live COM (`GetActiveObject("Excel.Application")`)
pub async fn live_excel_action(
    action: &str,
    sheet: Option<&str>,
    range_or_cell: Option<&str>,
    value: Option<&str>,
    save: bool,
) -> Result<LiveExcelResult> {
    #[cfg(target_os = "macos")]
    {
        live_excel_macos(action, sheet, range_or_cell, value, save).await
    }
    #[cfg(target_os = "windows")]
    {
        live_excel_windows(action, sheet, range_or_cell, value, save).await
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (sheet, range_or_cell, value, save);
        Err(anyhow!(
            "live_excel_action(`{action}`) requires macOS or Windows; use offline read/write on Linux"
        ))
    }
}

#[cfg(target_os = "macos")]
async fn live_excel_macos(
    action: &str,
    sheet: Option<&str>,
    range_or_cell: Option<&str>,
    value: Option<&str>,
    save: bool,
) -> Result<LiveExcelResult> {
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let sheet_expr = match sheet.filter(|s| !s.is_empty()) {
        Some(s) => format!(r#"worksheet "{}""#, esc(s)),
        None => "active sheet".to_string(),
    };

    let script = match action {
        "list_open" => r#"
            tell application "Microsoft Excel"
                if not running then return "[]"
                set out to ""
                repeat with wb in workbooks
                    set out to out & (name of wb) & linefeed
                end repeat
                return out
            end tell
        "#
        .to_string(),
        "live_read" => {
            let rng = esc(range_or_cell.unwrap_or("A1:E10"));
            format!(
                r#"
                tell application "Microsoft Excel"
                    if not running then error "Microsoft Excel is not running"
                    tell {sheet_expr} of active workbook
                        return string value of range "{rng}"
                    end tell
                end tell
                "#
            )
        }
        "live_write" => {
            let cell = esc(range_or_cell.ok_or_else(|| anyhow!("`cell` is required"))?);
            let val = esc(value.ok_or_else(|| anyhow!("`value` is required"))?);
            let save_line = if save { "save active workbook" } else { "" };
            format!(
                r#"
                tell application "Microsoft Excel"
                    if not running then error "Microsoft Excel is not running"
                    tell {sheet_expr} of active workbook
                        set value of range "{cell}" to "{val}"
                    end tell
                    {save_line}
                    return "updated {cell}"
                end tell
                "#
            )
        }
        other => return Err(anyhow!("unsupported live excel action `{other}`")),
    };

    let out = Command::new("osascript")
        .args(["-e", &script])
        .output()
        .await
        .context("failed to invoke osascript for Microsoft Excel")?;

    if !out.status.success() {
        return Err(anyhow!(
            "Excel AppleScript error: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }

    Ok(LiveExcelResult {
        platform: "macos".into(),
        action: action.to_string(),
        detail: "Executed live Microsoft Excel operation via macOS AppleScript".into(),
        output: Some(String::from_utf8_lossy(&out.stdout).trim().to_string()),
    })
}

#[cfg(target_os = "windows")]
async fn live_excel_windows(
    action: &str,
    sheet: Option<&str>,
    range_or_cell: Option<&str>,
    value: Option<&str>,
    save: bool,
) -> Result<LiveExcelResult> {
    let esc = |s: &str| s.replace('\'', "''");
    let sheet_line = match sheet.filter(|s| !s.is_empty()) {
        Some(s) => format!("$ws = $excel.ActiveWorkbook.Worksheets.Item('{}')", esc(s)),
        None => "$ws = $excel.ActiveWorkbook.ActiveSheet".to_string(),
    };

    let ps = match action {
        "list_open" => r#"
            $excel = [Runtime.InteropServices.Marshal]::GetActiveObject('Excel.Application')
            $excel.Workbooks | ForEach-Object { $_.Name }
        "#
        .to_string(),
        "live_read" => {
            let rng = esc(range_or_cell.unwrap_or("A1:E10"));
            format!(
                r#"
                $excel = [Runtime.InteropServices.Marshal]::GetActiveObject('Excel.Application')
                {sheet_line}
                $ws.Range('{rng}').Value2 | ConvertTo-Json -Compress
                "#
            )
        }
        "live_write" => {
            let cell = esc(range_or_cell.ok_or_else(|| anyhow!("`cell` is required"))?);
            let val = esc(value.ok_or_else(|| anyhow!("`value` is required"))?);
            let save_line = if save {
                "$excel.ActiveWorkbook.Save()"
            } else {
                ""
            };
            format!(
                r#"
                $excel = [Runtime.InteropServices.Marshal]::GetActiveObject('Excel.Application')
                {sheet_line}
                $ws.Range('{cell}').Value2 = '{val}'
                {save_line}
                'updated {cell}'
                "#
            )
        }
        other => return Err(anyhow!("unsupported live excel action `{other}`")),
    };

    let out = Command::new("powershell")
        .args(["-NoProfile", "-Command", &ps])
        .output()
        .await
        .context("failed to invoke PowerShell Excel COM")?;

    if !out.status.success() {
        return Err(anyhow!(
            "Excel COM error: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }

    Ok(LiveExcelResult {
        platform: "windows".into(),
        action: action.to_string(),
        detail: "Executed live Microsoft Excel operation via Windows COM".into(),
        output: Some(String::from_utf8_lossy(&out.stdout).trim().to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn offline_excel_create_write_and_read_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("cue_excel_test_{}.xlsx", std::process::id()));
        let path_str = tmp.display().to_string();
        let _ = std::fs::remove_file(&tmp);

        let w = write_workbook_offline(
            path_str.clone(),
            Some("Summary".into()),
            vec![
                CellWrite {
                    cell: "A1".into(),
                    value: Some("Item".into()),
                    formula: None,
                },
                CellWrite {
                    cell: "B1".into(),
                    value: Some("Score".into()),
                    formula: None,
                },
                CellWrite {
                    cell: "A2".into(),
                    value: Some("Rust MCP".into()),
                    formula: None,
                },
                CellWrite {
                    cell: "B2".into(),
                    value: Some("99".into()),
                    formula: None,
                },
                CellWrite {
                    cell: "B3".into(),
                    value: None,
                    formula: Some("=B2*1".into()),
                },
            ],
            true,
        )
        .await
        .unwrap();

        assert!(w.created_new_file);
        assert_eq!(w.sheet, "Summary");
        assert_eq!(w.written_cells, 5);

        let r = read_workbook_offline(path_str.clone(), Some("Summary".into()), 50)
            .await
            .unwrap();
        assert_eq!(r.active_sheet, "Summary");
        assert_eq!(r.rows[0][0], "Item");
        assert_eq!(r.rows[1][0], "Rust MCP");
        assert_eq!(r.rows[1][1], "99");
        assert_eq!(r.rows[2][1], "=B2*1");

        // Edit an existing cell without recreating
        let w2 = write_workbook_offline(
            path_str.clone(),
            Some("Summary".into()),
            vec![CellWrite {
                cell: "B2".into(),
                value: Some("100".into()),
                formula: None,
            }],
            false,
        )
        .await
        .unwrap();
        assert!(!w2.created_new_file);

        let r2 = read_workbook_offline(path_str, Some("Summary".into()), 50)
            .await
            .unwrap();
        assert_eq!(r2.rows[1][1], "100");

        let _ = std::fs::remove_file(&tmp);
    }
}
