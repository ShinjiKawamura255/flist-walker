//! Only workers build or traverse the full report. Sharing and releasing a
//! snapshot on the UI thread require a fixed number of allocations.
use super::{ensure, Result, Warning};
use std::{ops::Range, sync::Arc};

pub(crate) const MAX_WARNINGS: usize = 100_000;
pub(crate) const MAX_WARNING_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const WARNING_LIMIT: &str =
    "Scan warnings exceed the count or size limit. FileList unchanged";

impl Warning {
    pub(crate) fn weight(&self) -> usize {
        // Include the row envelope and worst case JSON escaping of controls.
        let escaped = |s: &str| {
            s.bytes()
                .map(|b| match b {
                    0..=31 => 6,
                    b'"' | b'\\' => 2,
                    _ => 1,
                })
                .sum::<usize>()
        };
        64 + escaped(&self.path) + escaped(&self.reason)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Warnings(Arc<Table>);

#[derive(Debug, Default, PartialEq, Eq)]
struct Table {
    text: String,
    paths: Vec<Range<usize>>,
    groups: Vec<(Range<usize>, Range<usize>)>,
}

impl Warnings {
    pub(crate) fn summary(&self, full: bool) -> &'static str {
        if full {
            "Unverified old entries omitted."
        } else {
            "Previous entries retained where available."
        }
    }
    pub(crate) fn collect(mut rows: Vec<Warning>) -> Result<Self> {
        ensure!(rows.len() <= MAX_WARNINGS, WARNING_LIMIT);
        let mut size = 0;
        for row in &rows {
            ensure!(row.valid(), "Invalid partial scan path");
            size += row.weight();
            ensure!(size <= MAX_WARNING_BYTES, WARNING_LIMIT);
        }
        rows.sort_by(|a, b| a.reason.cmp(&b.reason));
        let mut table = Table::default();
        table.paths.reserve(rows.len());
        for group in rows.chunk_by(|a, b| a.reason == b.reason) {
            let start = table.text.len();
            table.text.push_str(&group[0].reason);
            let reason = start..table.text.len();
            let first = table.paths.len();
            for row in group {
                let start = table.text.len();
                table.text.push_str(&row.path);
                table.paths.push(start..table.text.len());
            }
            table.groups.push((reason, first..table.paths.len()));
        }
        Ok(Self(Arc::new(table)))
    }

    pub(crate) fn copy_text(&self) -> String {
        let mut text = String::new();
        for (path, reason) in self.rows() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(path);
            text.push_str(" — ");
            text.push_str(reason);
        }
        text
    }
    pub(crate) fn len(&self) -> usize {
        self.0.paths.len()
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.0.paths.is_empty()
    }
    pub(crate) fn group_count(&self) -> usize {
        self.0.groups.len()
    }
    pub(crate) fn group(&self, n: usize) -> (&str, Range<usize>) {
        let (reason, rows) = &self.0.groups[n];
        (&self.0.text[reason.clone()], rows.clone())
    }
    pub(crate) fn path(&self, n: usize) -> &str {
        &self.0.text[self.0.paths[n].clone()]
    }
    pub(crate) fn paths(&self) -> impl Iterator<Item = &str> {
        (0..self.len()).map(|i| self.path(i))
    }
    pub(crate) fn rows(&self) -> impl Iterator<Item = (&str, &str)> {
        (0..self.group_count()).flat_map(move |i| {
            let (reason, range) = self.group(i);
            range.map(move |n| (self.path(n), reason))
        })
    }

    #[cfg(test)]
    pub(crate) fn push(&mut self, warning: Warning) {
        let mut rows = self
            .rows()
            .map(|(p, r)| Warning {
                path: p.into(),
                reason: r.into(),
            })
            .collect::<Vec<_>>();
        rows.push(warning);
        *self = Self::collect(rows).unwrap();
    }
    #[cfg(test)]
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tc_241_warning_limits_and_copy_include_every_group() {
        let row = |path: &str, reason: &str| Warning {
            path: path.into(),
            reason: reason.into(),
        };
        let report = Warnings::collect(vec![
            row("b", "gone"),
            row("c", "denied"),
            row("a", "denied"),
        ])
        .unwrap();
        assert_eq!(report.group(0), ("denied", 0..2));
        assert_eq!(report.copy_text(), "c — denied\na — denied\nb — gone");
        for path in ["a\nb", "../outside", "a\\b", "/root"] {
            assert!(Warnings::collect(vec![row(path, "x")]).is_err());
        }
        let short = row("x", "denied");
        assert!(Warnings::collect(vec![short.clone(); MAX_WARNINGS + 1]).is_err());
        assert_eq!(
            Warnings::collect(vec![short; MAX_WARNINGS]).unwrap().len(),
            MAX_WARNINGS
        );
        let escaped = row(&"\t".repeat(1000), "denied");
        assert!(Warnings::collect(vec![
            escaped.clone();
            MAX_WARNING_BYTES / escaped.weight() + 1
        ])
        .is_err());
    }
}
