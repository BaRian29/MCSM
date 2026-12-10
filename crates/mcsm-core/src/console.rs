//! Historique partagé par le gestionnaire et les consoles de bureau et mobile.

use std::collections::VecDeque;

use crate::model::LogLine;

/// Capacité cumulée des chaînes par console, en plus de la limite de lignes.
pub(crate) const MAX_TEXT_BYTES: usize = 8 * 1024 * 1024;

/// Conserve les lignes les plus récentes, sans déplacer le reste à chaque éviction.
#[derive(Debug, Default)]
pub struct ConsoleBuffer<const MAX_LINES: usize> {
    lines: VecDeque<LogLine>,
    bytes: usize,
}

impl<const MAX_LINES: usize> ConsoleBuffer<MAX_LINES> {
    /// Lignes conservées, de la plus ancienne à la plus récente.
    #[must_use]
    pub const fn lines(&self) -> &VecDeque<LogLine> {
        &self.lines
    }

    /// Curseur de la prochaine lecture incrémentale.
    #[must_use]
    pub fn last_seq(&self) -> u64 {
        self.lines.back().map_or(0, |line| line.seq)
    }

    pub(crate) fn push(&mut self, mut line: LogLine) {
        if MAX_LINES == 0 {
            return;
        }
        // Une commande ou une ligne d'un ancien hôte peut dépasser le plafond.
        let text = &mut line.text;
        if text.capacity() > MAX_TEXT_BYTES {
            let mut end = MAX_TEXT_BYTES.min(text.len());
            while !text.is_char_boundary(end) {
                end = end.saturating_sub(1);
            }
            text.truncate(end);
            text.shrink_to_fit();
        }
        while self.lines.len() >= MAX_LINES
            || self.bytes.saturating_add(text.capacity()) > MAX_TEXT_BYTES
        {
            let Some(old) = self.lines.pop_front() else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(old.text.capacity());
        }
        self.bytes = self.bytes.saturating_add(text.capacity());
        self.lines.push_back(line);
    }
}

impl<const MAX_LINES: usize> Extend<LogLine> for ConsoleBuffer<MAX_LINES> {
    fn extend<T: IntoIterator<Item = LogLine>>(&mut self, lines: T) {
        for line in lines {
            self.push(line);
        }
    }
}
