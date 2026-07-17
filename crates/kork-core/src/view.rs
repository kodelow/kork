use crate::model::Trace;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortMode {
    /// Execution order, with section header rows where annotations change.
    Sequence,
    /// Heaviest duration first (no section rows).
    Duration,
    /// Longest wait first (no section rows).
    Wait,
}

impl SortMode {
    pub fn from_u32(v: u32) -> SortMode {
        match v {
            1 => SortMode::Duration,
            2 => SortMode::Wait,
            _ => SortMode::Sequence,
        }
    }
}

pub const ROW_STEP: u32 = 0;
pub const ROW_GROUP: u32 = 1;
pub const ROW_SECTION: u32 = 2;

pub struct Row {
    pub kind: u32,
    /// First step of this row (u32::MAX for section headers).
    pub step: u32,
    /// Steps aggregated into this row (1 for plain steps).
    pub count: u32,
    pub dur: f64,
    pub wait: f64,
    pub name_id: u32,
    /// 0 cpu / 1 runtime / 2 gpu (of the first step); 0 for sections.
    pub cat_kind: u32,
}

#[derive(Default)]
pub struct RowView {
    pub rows: Vec<Row>,
    /// Row index of each step (its own row, or the group that swallowed it).
    pub row_of_step: Vec<u32>,
}

/// Build the display rows: optional grouping of consecutive same-name runs
/// (within one section), section headers in sequence sort, and re-sorting by
/// duration/wait for the hotspot views.
pub fn build_rows(trace: &Trace, sort: SortMode, group: bool) -> RowView {
    let steps = &trace.steps;
    let n = steps.len();
    let name_of = |s: usize| trace.name_id[steps.event[s] as usize];
    let dur_of = |s: usize| trace.dur[steps.event[s] as usize];

    let mut rows: Vec<Row> = Vec::new();
    let mut row_of_step = vec![u32::MAX; n];
    let sections_enabled = sort == SortMode::Sequence && steps.section.iter().any(|&x| x != u32::MAX);

    let mut cur_section = u32::MAX;
    let mut section_row: Option<usize> = None;
    let mut s = 0;
    while s < n {
        if sections_enabled && steps.section[s] != cur_section {
            cur_section = steps.section[s];
            section_row = None;
            if cur_section != u32::MAX {
                rows.push(Row {
                    kind: ROW_SECTION,
                    step: u32::MAX,
                    count: 0,
                    dur: 0.0,
                    wait: 0.0,
                    name_id: cur_section,
                    cat_kind: 0,
                });
                section_row = Some(rows.len() - 1);
            }
        }

        // Run of consecutive steps with the same name inside one section.
        let mut j = s + 1;
        if group {
            while j < n && name_of(j) == name_of(s) && steps.section[j] == steps.section[s] {
                j += 1;
            }
        }
        let count = (j - s) as u32;
        let dur: f64 = (s..j).map(dur_of).sum();
        let wait: f64 = (s..j).map(|k| steps.wait[k]).sum();
        for k in s..j {
            row_of_step[k] = rows.len() as u32;
        }
        rows.push(Row {
            kind: if count > 1 { ROW_GROUP } else { ROW_STEP },
            step: s as u32,
            count,
            dur,
            wait,
            name_id: name_of(s),
            cat_kind: steps.kind[s] as u32,
        });
        if let Some(sr) = section_row {
            rows[sr].count += count;
            rows[sr].dur += dur;
            rows[sr].wait += wait;
        }
        s = j;
    }

    if sort != SortMode::Sequence {
        rows.retain(|r| r.kind != ROW_SECTION);
        rows.sort_by(|a, b| {
            let (ka, kb) = match sort {
                SortMode::Wait => (a.wait, b.wait),
                _ => (a.dur, b.dur),
            };
            kb.partial_cmp(&ka).unwrap()
        });
        for (i, r) in rows.iter().enumerate() {
            if r.step != u32::MAX {
                for k in r.step..r.step + r.count {
                    row_of_step[k as usize] = i as u32;
                }
            }
        }
    }

    RowView { rows, row_of_step }
}
