use std::path::{Component, Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use calamine::{open_workbook_auto, Reader};
use serde::{Deserialize, Serialize};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use tokio::process::Command;

/// Validates and canonicalizes a spreadsheet path, blocking `..` traversal,
/// target symlinks, and non-spreadsheet extensions, while normalizing OS path
/// aliases (e.g. `/tmp` -> `/private/tmp` on macOS) so locks share a single key.
pub fn validate_and_canonicalize_excel_path(raw: &str, for_write: bool) -> Result<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("spreadsheet path must not be empty"));
    }

    let p = Path::new(trimmed);
    for comp in p.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(anyhow!(
                "path traversal (`..`) is not allowed in spreadsheet path `{trimmed}`"
            ));
        }
    }

    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    let allowed = if for_write {
        matches!(ext.as_str(), "xlsx" | "xlsm")
    } else {
        matches!(ext.as_str(), "xlsx" | "xlsm" | "xls" | "ods")
    };
    if !allowed {
        return Err(anyhow!(
            "unsupported spreadsheet extension `.{ext}` for `{trimmed}` (expected {})",
            if for_write {
                ".xlsx or .xlsm"
            } else {
                ".xlsx, .xlsm, .xls, or .ods"
            }
        ));
    }

    // Reject symlinks on the target path itself (including dangling symlinks).
    if let Ok(meta) = std::fs::symlink_metadata(p) {
        if meta.file_type().is_symlink() {
            return Err(anyhow!(
                "refusing to follow symlink spreadsheet path `{trimmed}`"
            ));
        }
    }

    // Canonicalize existing file or nearest existing parent so `/tmp/a.xlsx` and
    // `/private/tmp/a.xlsx` map to the exact same canonical path & Tier-2 lock key.
    if p.exists() {
        let canon = std::fs::canonicalize(p)
            .with_context(|| format!("failed to canonicalize `{trimmed}`"))?;
        return Ok(canon);
    }

    let file_name = p
        .file_name()
        .ok_or_else(|| anyhow!("invalid spreadsheet filename `{trimmed}`"))?;
    let parent = p.parent().unwrap_or_else(|| Path::new("."));
    let canon_parent = if parent.as_os_str().is_empty() {
        std::env::current_dir()?
    } else if parent.exists() {
        std::fs::canonicalize(parent)
            .with_context(|| format!("failed to canonicalize parent of `{trimmed}`"))?
    } else {
        // Walk up to the nearest existing ancestor and re-append non-existent tail components.
        let mut missing_tail = Vec::new();
        let mut cur = parent;
        while !cur.exists() {
            if let Some(name) = cur.file_name() {
                missing_tail.push(name.to_os_string());
            }
            match cur.parent() {
                Some(next) if !next.as_os_str().is_empty() => cur = next,
                _ => break,
            }
        }
        let mut base = if cur.exists() {
            std::fs::canonicalize(cur)?
        } else {
            std::env::current_dir()?
        };
        for seg in missing_tail.into_iter().rev() {
            base.push(seg);
        }
        base
    };

    Ok(canon_parent.join(file_name))
}

/// Validates an Excel A1 cell coordinate (`A1`..=`XFD1048576`).
pub fn validate_a1_coord(raw: &str) -> Result<String> {
    let s = raw.trim().to_ascii_uppercase();
    if s.is_empty() {
        return Err(anyhow!("cell coordinate must not be empty"));
    }
    let split_idx = s
        .find(|c: char| !c.is_ascii_alphabetic())
        .ok_or_else(|| anyhow!("invalid cell coordinate `{raw}`: missing row number"))?;
    let col_part = &s[..split_idx];
    let row_part = &s[split_idx..];

    if col_part.is_empty()
        || col_part.len() > 3
        || !col_part.bytes().all(|b| b.is_ascii_uppercase())
    {
        return Err(anyhow!("invalid cell column in `{raw}`"));
    }
    if row_part.is_empty()
        || row_part.starts_with('0')
        || !row_part.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(anyhow!("invalid cell row in `{raw}` (must be 1..=1048576)"));
    }

    let mut col_num: u32 = 0;
    for b in col_part.bytes() {
        col_num = col_num * 26 + u32::from(b - b'A' + 1);
    }
    if !(1..=16_384).contains(&col_num) {
        return Err(anyhow!(
            "cell column `{col_part}` exceeds Excel max column XFD (16384)"
        ));
    }

    let row_num: u32 = row_part
        .parse()
        .map_err(|_| anyhow!("invalid cell row `{row_part}`"))?;
    if !(1..=1_048_576).contains(&row_num) {
        return Err(anyhow!(
            "cell row `{row_num}` exceeds Excel max row 1048576"
        ));
    }

    Ok(s)
}

/// Validates an Excel A1 cell or `A1:B2` range reference.
pub fn validate_a1_range(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if let Some((a, b)) = trimmed.split_once(':') {
        let ca = validate_a1_coord(a)?;
        let cb = validate_a1_coord(b)?;
        Ok(format!("{ca}:{cb}"))
    } else {
        validate_a1_coord(trimmed)
    }
}

/// Validates an OOXML worksheet name (1..=31 chars, forbids `\/?*[]:` and leading/trailing `'`).
pub fn validate_sheet_name(name: &str) -> Result<()> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("sheet name must not be empty"));
    }
    if trimmed.chars().count() > 31 {
        return Err(anyhow!(
            "sheet name `{trimmed}` exceeds Excel 31-character limit"
        ));
    }
    if trimmed.chars().any(|c| {
        matches!(
            c,
            '\\' | '/' | '?' | '*' | '[' | ']' | ':' | '\n' | '\r' | '\0'
        )
    }) {
        return Err(anyhow!(
            "sheet name `{trimmed}` contains illegal Excel characters (\\ / ? * [ ] :)"
        ));
    }
    if trimmed.starts_with('\'') || trimmed.ends_with('\'') {
        return Err(anyhow!(
            "sheet name `{trimmed}` must not start or end with a single quote"
        ));
    }
    Ok(())
}

fn should_preserve_as_text(val: &str) -> bool {
    let s = val.strip_prefix('-').unwrap_or(val);
    s.len() > 1
        && s.starts_with('0')
        && !s.starts_with("0.")
        && s.bytes().all(|b| b.is_ascii_digit())
}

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
        let canon = validate_and_canonicalize_excel_path(&path, false)?;
        if !canon.exists() {
            return Err(anyhow!("workbook not found: {}", canon.display()));
        }

        let mut workbook = open_workbook_auto(&canon)
            .with_context(|| format!("failed to open workbook `{}`", canon.display()))?;
        let sheet_names = workbook.sheet_names().to_vec();
        if sheet_names.is_empty() {
            return Err(anyhow!("workbook `{}` contains no sheets", canon.display()));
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
            path: canon.display().to_string(),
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

/// L1 Offline `.xlsx` writer powered by `umya-spreadsheet`.
/// Creates or updates cells and formulas without launching Microsoft Excel.
pub async fn write_workbook_offline(
    path: String,
    sheet_name: Option<String>,
    cells: Vec<CellWrite>,
    create_if_missing: bool,
) -> Result<WorkbookWriteResult> {
    tokio::task::spawn_blocking(move || {
        let canon = validate_and_canonicalize_excel_path(&path, true)?;
        let p = canon.as_path();

        // Validate all coordinates & sheet name upfront BEFORE touching disk.
        if let Some(ref s) = sheet_name {
            if !s.trim().is_empty() {
                validate_sheet_name(s)?;
            }
        }
        let mut validated_cells = Vec::with_capacity(cells.len());
        for cw in &cells {
            let coord = validate_a1_coord(&cw.cell)?;
            if cw.formula.is_none() && cw.value.is_none() {
                return Err(anyhow!(
                    "cell `{coord}` must specify either `value` or `formula`"
                ));
            }
            validated_cells.push((coord, cw.value.clone(), cw.formula.clone()));
        }

        let created_new_file = !p.exists();
        let mut book = if p.exists() {
            umya_spreadsheet::reader::xlsx::read(p)
                .with_context(|| format!("failed to read `{}` for editing", p.display()))?
        } else if create_if_missing {
            if let Some(parent) = p.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            umya_spreadsheet::new_file()
        } else {
            return Err(anyhow!(
                "workbook `{}` does not exist (set create_if_missing=true to create it)",
                p.display()
            ));
        };

        let target_sheet = sheet_name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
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
        for (coord, value, formula) in &validated_cells {
            let cell = ws.cell_mut(coord.as_str());
            if let Some(ref f) = formula {
                let clean = f.trim().trim_start_matches('=');
                // Clear any previous literal cached value (<v>) before setting formula
                // so readers don't observe stale values when overwriting literal -> formula.
                cell.set_value_string("");
                cell.set_formula(clean);
                written += 1;
            } else if let Some(ref val) = value {
                // Clear any existing formula when overwriting formula -> literal value.
                cell.set_formula("");
                if should_preserve_as_text(val) {
                    cell.set_value_string(val);
                } else {
                    cell.set_value(val);
                }
                written += 1;
            }
        }

        // Write atomically via sibling temp file to prevent half-written/corrupt workbooks.
        let tmp_name = format!(
            ".{}.cue_tmp_{}_{}",
            p.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("book.xlsx"),
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let tmp_path = p.with_file_name(tmp_name);
        umya_spreadsheet::writer::xlsx::write(&book, &tmp_path)
            .with_context(|| format!("failed to write temp workbook `{}`", tmp_path.display()))?;
        if let Err(e) = std::fs::rename(&tmp_path, p) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(anyhow!("failed to commit workbook `{}`: {e}", p.display()));
        }

        Ok(WorkbookWriteResult {
            path: p.display().to_string(),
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
    let action_norm = action.trim().to_ascii_lowercase();
    if let Some(s) = sheet.filter(|s| !s.trim().is_empty()) {
        validate_sheet_name(s)?;
    }
    let validated_range = match range_or_cell.filter(|r| !r.trim().is_empty()) {
        Some(r) => Some(validate_a1_range(r)?),
        None => None,
    };

    #[cfg(target_os = "macos")]
    {
        live_excel_macos(
            &action_norm,
            sheet.map(str::trim).filter(|s| !s.is_empty()),
            validated_range.as_deref(),
            value,
            save,
        )
        .await
    }
    #[cfg(target_os = "windows")]
    {
        live_excel_windows(
            &action_norm,
            sheet.map(str::trim).filter(|s| !s.is_empty()),
            validated_range.as_deref(),
            value,
            save,
        )
        .await
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (validated_range, value, save);
        Err(anyhow!(
            "live_excel_action(`{action_norm}`) requires macOS or Windows; use offline read/write on Linux"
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
    let esc = |s: &str| {
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace(['\r', '\n'], " ")
    };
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
    // Pass all dynamic parameters via environment variables into a STATIC PowerShell script
    // so ASCII quotes, Unicode smart quotes (U+2018-U+201B), backticks, `$()`, and newlines
    // can NEVER break out into PowerShell code execution.
    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command"]);

    let static_script: &str = match action {
        "list_open" => {
            r#"
$excel = [Runtime.InteropServices.Marshal]::GetActiveObject('Excel.Application')
$excel.Workbooks | ForEach-Object { $_.Name }
"#
        }
        "live_read" => {
            cmd.env("CUE_XL_RANGE", range_or_cell.unwrap_or("A1:E10"));
            if let Some(s) = sheet {
                cmd.env("CUE_XL_SHEET", s);
            }
            r#"
$excel = [Runtime.InteropServices.Marshal]::GetActiveObject('Excel.Application')
$ws = if ($env:CUE_XL_SHEET) { $excel.ActiveWorkbook.Worksheets.Item($env:CUE_XL_SHEET) } else { $excel.ActiveWorkbook.ActiveSheet }
$ws.Range($env:CUE_XL_RANGE).Value2 | ConvertTo-Json -Compress
"#
        }
        "live_write" => {
            let cell = range_or_cell.ok_or_else(|| anyhow!("`cell` is required"))?;
            let val = value.ok_or_else(|| anyhow!("`value` is required"))?;
            cmd.env("CUE_XL_RANGE", cell);
            cmd.env("CUE_XL_VALUE", val);
            cmd.env("CUE_XL_SAVE", if save { "1" } else { "0" });
            if let Some(s) = sheet {
                cmd.env("CUE_XL_SHEET", s);
            }
            r#"
$excel = [Runtime.InteropServices.Marshal]::GetActiveObject('Excel.Application')
$ws = if ($env:CUE_XL_SHEET) { $excel.ActiveWorkbook.Worksheets.Item($env:CUE_XL_SHEET) } else { $excel.ActiveWorkbook.ActiveSheet }
$rng = $ws.Range($env:CUE_XL_RANGE)
$val = $env:CUE_XL_VALUE
if ($val.StartsWith('=')) { $rng.NumberFormat = '@' }
$rng.Value2 = $val
if ($env:CUE_XL_SAVE -eq '1') { $excel.ActiveWorkbook.Save() }
"updated $($env:CUE_XL_RANGE)"
"#
        }
        other => return Err(anyhow!("unsupported live excel action `{other}`")),
    };

    let out = cmd
        .arg(static_script)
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

        let r2 = read_workbook_offline(path_str.clone(), Some("Summary".into()), 50)
            .await
            .unwrap();
        assert_eq!(r2.rows[1][1], "100");

        // Leading zeros preserved as text, and value -> formula clears stale cached <v>
        write_workbook_offline(
            path_str.clone(),
            Some("Summary".into()),
            vec![CellWrite {
                cell: "C1".into(),
                value: Some("00123".into()),
                formula: None,
            }],
            false,
        )
        .await
        .unwrap();
        let r3 = read_workbook_offline(path_str.clone(), Some("Summary".into()), 50)
            .await
            .unwrap();
        assert_eq!(r3.rows[0][2], "00123");

        write_workbook_offline(
            path_str.clone(),
            Some("Summary".into()),
            vec![CellWrite {
                cell: "C1".into(),
                value: None,
                formula: Some("=B2*2".into()),
            }],
            false,
        )
        .await
        .unwrap();
        let r4 = read_workbook_offline(path_str, Some("Summary".into()), 50)
            .await
            .unwrap();
        assert_eq!(r4.rows[0][2], "=B2*2");

        let _ = std::fs::remove_file(&tmp);
    }

    #[tokio::test]
    async fn offline_excel_rejects_bad_coords_sheets_and_paths() {
        let tmp = std::env::temp_dir().join(format!("cue_excel_bad_{}.xlsx", std::process::id()));
        let path_str = tmp.display().to_string();

        for bad_coord in ["INVALID", "A0", "0A", "", "ZZZZ9999999", "XFE1", "A1048577"] {
            assert!(
                validate_a1_coord(bad_coord).is_err(),
                "expected invalid coord: {bad_coord}"
            );
        }
        assert_eq!(validate_a1_coord("xfd1048576").unwrap(), "XFD1048576");

        for bad_sheet in [
            "",
            "A/B",
            "A:B",
            "[bad]",
            "Sheet*1",
            "'lead",
            &"a".repeat(32),
        ] {
            assert!(
                validate_sheet_name(bad_sheet).is_err(),
                "expected invalid sheet: {bad_sheet}"
            );
        }

        // Bad extension and traversal rejected
        assert!(validate_and_canonicalize_excel_path("/tmp/sub/../evil.xlsx", true).is_err());
        assert!(validate_and_canonicalize_excel_path("/tmp/not_excel.conf", true).is_err());

        // Writing invalid coord returns Err instead of panicking worker
        let err = write_workbook_offline(
            path_str,
            None,
            vec![CellWrite {
                cell: "INVALID".into(),
                value: Some("x".into()),
                formula: None,
            }],
            true,
        )
        .await;
        assert!(err.is_err());
        let _ = std::fs::remove_file(&tmp);
    }
}
