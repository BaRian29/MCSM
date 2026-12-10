//! Formats d'heure locale utilisés sur disque et dans le journal d'accès.

use std::fmt::Display;

pub enum TimestampFormat {
    File,
    Upload,
    AccessCode,
    Journal,
}

impl TimestampFormat {
    pub(crate) fn now(self) -> impl Display {
        self.at(jiff::ZonedDateTime::now().datetime())
    }

    fn at(self, local: jiff::civil::DateTime) -> impl Display {
        local.strftime(match self {
            Self::File => "%Y%m%d-%H%M%S",
            Self::Upload => "%H%M%S%9f",
            Self::AccessCode => "%Y-%m-%d %H:%M",
            Self::Journal => "%Y-%m-%d %H:%M:%S",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::TimestampFormat;

    #[test]
    fn local_timestamps_keep_their_formats_and_upload_precision() {
        let local = "2026-03-04T00:05:06.007800".parse().unwrap();
        assert_eq!(
            TimestampFormat::File.at(local).to_string(),
            "20260304-000506"
        );
        assert_eq!(
            TimestampFormat::Upload.at(local).to_string(),
            "000506007800000"
        );
        assert_eq!(
            TimestampFormat::AccessCode.at(local).to_string(),
            "2026-03-04 00:05"
        );
        assert_eq!(
            TimestampFormat::Journal.at(local).to_string(),
            "2026-03-04 00:05:06"
        );
    }
}
