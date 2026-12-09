//! Upload progress dialog: header, aggregate summary, per-file rows and the
//! footer controls, for the active session and the done summary.
//!
//! `UploadProgressDialog.tsx:31-69` (dialog + summary + details),
//! `UploadProgressDetails.tsx` (stat tiles, per-file status rows, retry/close),
//! `UploadFileList.tsx:81-131` (file-type glyph by video extension,
//! `UploadProgressRow` name + bar + percent) and `UploadCompletion.tsx`
//! (completion title, counts, retry/close) at rev `82415edd`.

use std::path::Path;

use ente_sync::{SkipReason, UploadRefusal};
use ente_ui::icons;
use ente_ui::tokens::{Palette, radius, type_};
use ente_upload::{Failure, Outcome, Stage};
use rune::{Color, El, col, el, icon, row, text};

use crate::machine::{FileUiState, UploadFileUi, UploadUiEvent};
use crate::view::{FooterKind, UploadPanel, card, completed_green, footer_button, header, skipped_blue};

/// Which footer and summary the dialog shows.
pub(crate) enum Phase {
    Active,
    Stopping,
    Finished,
}

pub(crate) struct Counts {
    pub active: usize,
    pub completed: usize,
    pub skipped: usize,
    pub failed: usize,
    pub cancelled: usize,
}

impl Counts {
    pub fn of(files: &[UploadFileUi]) -> Self {
        let mut counts = Self {
            active: 0,
            completed: 0,
            skipped: 0,
            failed: 0,
            cancelled: 0,
        };
        for file in files {
            match &file.state {
                FileUiState::Pending | FileUiState::Uploading { .. } => counts.active += 1,
                // The official client counts an already-present file as
                // skipped, not completed (`statFinishedTypes` in
                // `upload-progress-stats.ts:35-47`); the row still names it
                // distinctly via `outcome_label`.
                FileUiState::Finished {
                    outcome: Outcome::AlreadyPresent(_),
                }
                | FileUiState::Skipped { .. } => counts.skipped += 1,
                // A file linked into the album counts as completed (the
                // arrival happened; the row text stays honest), unlike the
                // official's `addedSymlink`, which no stat list includes.
                FileUiState::Finished { .. } => counts.completed += 1,
                FileUiState::Failed { .. }
                | FileUiState::Refused { .. }
                | FileUiState::Unresolved { .. }
                | FileUiState::Exhausted => counts.failed += 1,
                FileUiState::Cancelled => counts.cancelled += 1,
            }
        }
        counts
    }

    pub fn retryable(files: &[UploadFileUi]) -> usize {
        files.iter().filter(|f| f.state.retryable()).count()
    }

    pub fn settled(&self) -> usize {
        self.completed + self.skipped + self.failed + self.cancelled
    }
}

/// 0–100 from bytes done/total (`helpers.ts: normalizePercent`); a zero
/// total reports 0 instead of dividing (the machine only stores positive
/// totals on `Uploading`, so this is a display floor, not a state).
pub(crate) fn percent(done: u64, total: u64) -> u64 {
    if total == 0 {
        return 0;
    }
    ((done as u128).saturating_mul(100) / total as u128).min(100) as u64
}

fn is_video(path: &Path) -> bool {
    // `UploadFileList.tsx:84`: video extensions pick the movie glyph.
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("avi" | "m4v" | "mkv" | "mov" | "mp4" | "webm")
    )
}

pub(crate) fn file_name(path: &Path) -> String {
    // `UploadFileList.tsx:83`: the row shows the basename; unknown names fall
    // back to "file" (`UploadProgressDetails.tsx:82`, `t("file")`).
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "File".to_string())
}

fn stage_label(stage: Stage) -> &'static str {
    match stage {
        Stage::Read => "Reading file",
        Stage::Hash => "Hashing",
        Stage::Dedupe => "Checking for duplicates",
        Stage::Metadata => "Reading metadata",
        Stage::Thumbnail => "Making thumbnail",
        Stage::Encrypt => "Encrypting",
        Stage::UploadUrls => "Preparing upload",
        Stage::Put => "Uploading",
        Stage::Finalize => "Finalizing",
        Stage::LinkExisting { .. } => "Adding to album",
    }
}

fn failure_label(reason: Failure) -> &'static str {
    match reason {
        // Expired (403 refresh) and ZeroSize arrive as Skipped from the pump;
        // the generic bucket keeps exhaustiveness if one ever surfaces here.
        Failure::Io
        | Failure::Transient
        | Failure::Panic
        | Failure::Unsupported
        | Failure::Expired
        | Failure::ZeroSize => "Upload failed",
        Failure::SourceChanged => "File changed during upload",
        Failure::SourceMissing => "File not found",
        Failure::Authentication => "Sign in again to retry",
        Failure::Quota => "Not enough storage",
    }
}

fn skipped_label(reason: SkipReason) -> &'static str {
    // `index.ts:230-241` permanent-ineligibility classes.
    match reason {
        SkipReason::Unsupported => "Unsupported file",
        SkipReason::ZeroSize => "Empty file",
        SkipReason::TooLarge => "File too large",
    }
}

fn refused_label(reason: UploadRefusal) -> String {
    match reason {
        UploadRefusal::Closed => "Uploads are not available".to_string(),
        UploadRefusal::TooManyFiles { count } => format!("Too many files ({count})"),
        UploadRefusal::UnknownSession => "Session expired".to_string(),
    }
}

fn outcome_label(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Uploaded(_) => "Done",
        // The official client counts an already-present file as skipped
        // (`statFinishedTypes`); the row still names it distinctly.
        Outcome::AlreadyPresent(_) => "Already uploaded",
        Outcome::AddedToCollection(_) => "Added to album",
    }
}

/// The progress dialog body for one session state. Rows and footer dispatch
/// through `lens_mut`.
pub(crate) fn dialog<S: 'static>(
    p: &Palette,
    dark: bool,
    phase: &Phase,
    files: &[UploadFileUi],
    overall: u64,
    lens_mut: fn(&mut S) -> &mut UploadPanel,
    w: f32,
) -> El {
    let counts = Counts::of(files);
    let (title, _) = title_for(phase, &counts, files.len());
    let close = match phase {
        Phase::Finished => UploadUiEvent::CloseRequested,
        Phase::Active | Phase::Stopping => UploadUiEvent::CancelRequested,
    };
    let card_w = 714.0_f32.min((w - 32.0).max(0.0));
    let mut body = card(p, dark, "upload-dialog", card_w)
        .child(header(p, &title, close, lens_mut))
        .child(summary(p, dark, phase, &counts, overall))
        .child(tiles(p, phase, &counts))
        .child(rows(p, dark, files));
    body = match phase {
        Phase::Active => body.child(footer_button::<S>(
            p,
            "upload-stop",
            "Stop",
            FooterKind::Quiet,
            true,
            UploadUiEvent::CancelRequested,
            lens_mut,
        )),
        Phase::Stopping => body.child(
            el().key("upload-stopping")
                .role("status")
                .label("Stopping")
                .w_full()
                .h(52.0)
                .radius(radius::BUTTON)
                .center()
                .fill(p.fill_faint)
                .child(text("Stopping\u{2026}").font(type_::SMALL_LINE).color(p.text_muted)),
        ),
        Phase::Finished => {
            if Counts::retryable(files) > 0 {
                body = body.child(footer_button::<S>(
                    p,
                    "upload-retry",
                    "Retry failed uploads",
                    FooterKind::Primary,
                    true,
                    UploadUiEvent::RetryRequested,
                    lens_mut,
                ));
            }
            body.child(footer_button::<S>(
                p,
                "upload-dismiss",
                "Close",
                FooterKind::Quiet,
                true,
                UploadUiEvent::CloseRequested,
                lens_mut,
            ))
        }
    };
    body
}

fn title_for(phase: &Phase, counts: &Counts, total: usize) -> (String, String) {
    match phase {
        Phase::Finished => {
            // `UploadCompletion.tsx:115-131`: failures decide first. A stop
            // with completed files and no failures is "Upload stopped", never
            // "Some uploads failed" above a Failed tile of 0.
            let title = if counts.failed > 0 {
                if counts.completed > 0 {
                    "Some uploads failed"
                } else {
                    "Uploads failed"
                }
            } else if counts.cancelled > 0 {
                "Upload stopped"
            } else {
                "Your upload is done!"
            };
            (title.to_string(), counts_text(counts, total))
        }
        // `Upload.tsx` cancelling presentation: the wait is named, not counted.
        Phase::Stopping => ("File upload".to_string(), "Finishing active uploads safely".to_string()),
        Phase::Active => ("File upload".to_string(), counts_text(counts, total)),
    }
}

fn counts_text(counts: &Counts, total: usize) -> String {
    // `helpers.ts: uploadCountsText`: "N uploaded" plus skipped/failed/cancelled parts.
    let mut parts = if counts.settled() < total {
        vec![format!("{n} of {total} uploaded", n = counts.completed)]
    } else {
        vec![format!("{n} uploaded", n = counts.completed)]
    };
    if counts.skipped > 0 {
        parts.push(format!("{n} skipped", n = counts.skipped));
    }
    if counts.failed > 0 {
        parts.push(format!("{n} failed", n = counts.failed));
    }
    if counts.cancelled > 0 {
        parts.push(format!("{n} cancelled", n = counts.cancelled));
    }
    parts.join(" \u{b7} ")
}

/// Aggregate summary: headline counts plus the session bar while active
/// (`UploadProgressDialog.tsx:108-199`). `overall` is the panel's session
/// percent, monotone within a session.
fn summary(p: &Palette, dark: bool, phase: &Phase, counts: &Counts, overall: u64) -> El {
    let total = counts.settled() + counts.active;
    let (_, subtitle) = title_for(phase, counts, total);
    let mut stack = col()
        .key("upload-summary")
        .w_full()
        .gap(10.0)
        .child(text(subtitle).font(type_::SMALL).color(p.text_muted));
    if matches!(phase, Phase::Active) {
        stack = stack
            .child(bar(p, dark, overall, 14.0, "upload-overall-bar".to_string()))
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .child(text(format!("{overall}%")).font(type_::MINI).color(p.text_muted)),
            );
    }
    stack
}

/// The determinate bar: track plus fractional fill (`mainProgressSx`). The
/// track is the card's contrast fill (dark uses the faint fill; paper-on-
/// paper would be invisible).
fn bar(p: &Palette, dark: bool, pct: u64, height: f32, key: String) -> El {
    let fraction = (pct as f32 / 100.0).clamp(0.0, 1.0);
    el().key(key)
        .role("progressbar")
        .label("Upload progress")
        .range_value(pct as f64, 0.0, 100.0)
        .w_full()
        .h(height)
        .radius(height / 2.0)
        .fill(if dark { p.fill_faint } else { p.paper })
        .child(
            el().w_frac(fraction)
                .h_full()
                .radius(height / 2.0)
                .fill(completed_green())
                .a11y_hidden(),
        )
}

/// Stat tiles: In progress/Completed/Skipped/Failed while active, the
/// terminal tiles (plus Cancelled when any) when done
/// (`UploadProgressDetails.tsx`, `doneStatConfigs`).
fn tiles(p: &Palette, phase: &Phase, counts: &Counts) -> El {
    let mut grid = row().key("upload-stats").w_full().gap(10.0);
    if matches!(phase, Phase::Active) {
        grid = grid.child(tile(
            p,
            "upload-stat-active",
            "In progress",
            counts.active,
            p.text_muted,
        ));
    }
    grid = grid
        .child(tile(
            p,
            "upload-stat-completed",
            "Completed",
            counts.completed,
            completed_green(),
        ))
        .child(tile(
            p,
            "upload-stat-skipped",
            "Skipped",
            counts.skipped,
            skipped_blue(),
        ))
        .child(tile(p, "upload-stat-failed", "Failed", counts.failed, p.danger));
    if counts.cancelled > 0 {
        grid = grid.child(tile(
            p,
            "upload-stat-cancelled",
            "Cancelled",
            counts.cancelled,
            p.text_muted,
        ));
    }
    grid
}

fn tile(p: &Palette, key: &'static str, label: &str, value: usize, dot: Color) -> El {
    col()
        .key(key)
        .role("status")
        .label(format!("{label}: {value}"))
        .min_w(0.0)
        .gap(4.0)
        .padding(12.0)
        .radius(16.0)
        .fill(p.fill_faint)
        .child(
            row()
                .gap(6.0)
                .items_center()
                .child(el().size(6.0, 6.0).radius(3.0).fill(dot).a11y_hidden())
                .child(text(label).font(type_::MINI).color(p.text_muted).truncate()),
        )
        .child(text(value.to_string()).font(type_::SMALL).color(p.text))
}

/// Per-file rows in a bounded scroll viewport (`maxRowsListHeight` 181
/// while active, 300 when done; `UploadFileList.tsx` rows are 60 pt). The
/// `.scroll(...)` sits on the element carrying the `max_h` bound: an
/// unbounded inner viewport would lay out at full content height and the
/// outer clip would hide every row past the cap with no way to reach it.
fn rows(p: &Palette, dark: bool, files: &[UploadFileUi]) -> El {
    let done = files.iter().all(|f| f.state.settled());
    let mut list = col()
        .key("upload-rows")
        .w_full()
        .max_h(if done { 300.0 } else { 181.0 })
        .min_h(0.0)
        .clip_rounded(radius::TILE)
        .scroll(rune::ScrollSpec { stick_bottom: false });
    if files.is_empty() {
        return list.child(
            el().key("upload-rows-empty")
                .role("status")
                .w_full()
                .py(24.0)
                .center()
                .child(text("Getting your upload ready").font(type_::SMALL).color(p.text_muted)),
        );
    }
    for file in files {
        list = list.child(file_row(p, dark, file));
    }
    list
}

fn file_row(p: &Palette, dark: bool, file: &UploadFileUi) -> El {
    let name = file_name(&file.path);
    let glyph = if is_video(&file.path) {
        &icons::PLAY_CIRCLE_OUTLINE
    } else {
        &icons::IMAGE_ADD
    };
    let mut content = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(name).font(type_::SMALL).color(p.text).truncate());
    let mut trailing: El = el();
    match &file.state {
        FileUiState::Pending => {
            content = content.child(status_line(p, "Waiting to start"));
        }
        FileUiState::Uploading { stage, done, total } => {
            let pct = percent(*done, *total);
            content = content
                .child(status_line(
                    p,
                    &format!("{stage} \u{b7} {pct}%", stage = stage_label(*stage)),
                ))
                .child(bar(
                    p,
                    dark,
                    pct,
                    5.0,
                    format!("upload-row-bar-{job}", job = file.job.get()),
                ));
            trailing = text(format!("{pct}%")).font(type_::MINI).color(p.text_muted);
        }
        FileUiState::Finished { outcome } => {
            content = content.child(status_line(p, outcome_label(*outcome)));
            trailing = icon(&icons::CHECK, 18.0).color(completed_green());
        }
        FileUiState::Skipped { reason } => {
            content = content.child(status_line(p, skipped_label(*reason)));
        }
        FileUiState::Failed { reason } => {
            content = content.child(status_line(p, failure_label(*reason)));
            trailing = icon(&icons::ALERT_CIRCLE, 18.0).color(p.danger);
        }
        FileUiState::Refused { reason } => {
            content = content.child(status_line(p, &refused_label(*reason)));
            trailing = icon(&icons::ALERT_CIRCLE, 18.0).color(p.danger);
        }
        FileUiState::Cancelled => {
            content = content.child(status_line(p, "Cancelled"));
        }
        FileUiState::Unresolved { .. } => {
            content = content.child(status_line(p, "Couldn't confirm upload"));
            trailing = icon(&icons::ALERT_CIRCLE, 18.0).color(p.danger);
        }
        FileUiState::Exhausted => {
            content = content.child(status_line(p, "Upload failed"));
            trailing = icon(&icons::ALERT_CIRCLE, 18.0).color(p.danger);
        }
    }
    row()
        .key(format!("upload-file-{job}", job = file.job.get()))
        .w_full()
        .min_h(60.0)
        .py(12.0)
        .gap(12.0)
        .items_center()
        .child(
            el().size(36.0, 36.0)
                .radius(12.0)
                .center()
                .fill(p.fill_faint)
                .child(icon(glyph, 18.0).color(p.text_muted).a11y_hidden()),
        )
        .child(content)
        .child(trailing)
}

fn status_line(p: &Palette, status: &str) -> El {
    text(status).font(type_::MINI).color(p.text_muted).truncate()
}
