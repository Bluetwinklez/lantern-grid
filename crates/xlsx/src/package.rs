// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! OPC package access through `lantern-opc`: zip parts read against Lantern Grid's limits,
//! relationships with Lantern Grid's `Rel`, part-name resolution, and a deterministic zip writer.
//! Parts are parsed with this crate's XML reader.

use crate::IoError;
use crate::xml::{self, El};

pub use lantern_opc::{normalize, resolve, split_dir};

/// Largest decompressed part accepted.
pub const MAX_PART: u64 = 512 * 1024 * 1024;
/// Largest total decompressed size read from one package.
pub const MAX_TOTAL: u64 = 1024 * 1024 * 1024;
/// Most entries accepted in the zip directory.
pub const MAX_ENTRIES: usize = 200_000;

const LIMITS: lantern_opc::Limits = lantern_opc::Limits::new(MAX_ENTRIES, MAX_PART, MAX_TOTAL);

/// The package, read through two readers: `opc` for the parts this crate parses itself, and
/// `lantern` for the sheets, tables and comments. Each counts what it inflates on its own; what
/// they inflate together is held to one [`MAX_TOTAL`].
pub struct Package<'a> {
    opc: lantern_opc::LazyPackage<'a>,
    lantern: lantern_xlsx::Package<'a>,
    opc_spent: Spent,
    lantern_spent: Spent,
    /// Bytes of parts read a second time ([`Package::read_again`]), which don't count twice.
    reread: u64,
    /// [`MAX_TOTAL`], or less in tests.
    max_total: u64,
}

/// What one reader has inflated.
#[derive(Default)]
struct Spent {
    /// The reader's own count when it was last looked at.
    seen: u64,
    bytes: u64,
}

impl Spent {
    /// Takes in the reader's count. A read that fails puts it at the reader's whole budget; the
    /// other reader goes on, so that is charged as one part of the largest size, not as everything.
    fn update(&mut self, count: u64) -> u64 {
        if count > self.seen {
            self.bytes = self.bytes.saturating_add(if count >= MAX_TOTAL { MAX_PART } else { count - self.seen });
            self.seen = count;
        }
        self.bytes
    }
}

fn package_too_large() -> IoError {
    IoError::TooLarge("package expands to more than 1 GB".into())
}

/// A relationship.
#[derive(Clone, Debug)]
pub struct Rel {
    pub id: String,
    /// Last path segment of the relationship type (`worksheet`, `styles`, …): the same for the
    /// transitional and strict namespaces.
    pub kind: String,
    /// Resolved part name (no leading `/`), or the raw target for external relationships.
    pub target: String,
    pub external: bool,
}

/// Lantern Grid's wording of a package error.
fn error(e: lantern_opc::Error) -> IoError {
    use lantern_opc::Error as E;
    match e {
        E::Zip(m) | E::Write(m) => IoError::Zip(m),
        E::TooManyEntries { declared, .. } => IoError::TooLarge(format!("{declared} zip entries")),
        E::PartTooLarge { part, limit } => IoError::TooLarge(format!("{part} expands to more than {limit} bytes")),
        E::PackageTooLarge { .. } => package_too_large(),
        E::Xml { part, error } => IoError::Xml(format!("{part}: {error}")),
        e if e.is_limit() => IoError::TooLarge(e.to_string()),
        e => IoError::Zip(e.to_string()),
    }
}

/// Lantern Grid's wording of a `lantern-xlsx` error.
pub(crate) fn lantern_error(e: lantern_xlsx::Error) -> IoError {
    match e {
        lantern_xlsx::Error::Zip(m) => IoError::Zip(m),
        lantern_xlsx::Error::Xml(m) => IoError::Xml(m),
        lantern_xlsx::Error::Invalid(m) => IoError::Format(m),
        lantern_xlsx::Error::TooLarge(m) => IoError::TooLarge(m),
    }
}

impl<'a> Package<'a> {
    pub fn open(bytes: &'a [u8]) -> Result<Package<'a>, IoError> {
        Self::open_within(bytes, MAX_TOTAL)
    }

    fn open_within(bytes: &'a [u8], max_total: u64) -> Result<Package<'a>, IoError> {
        let opc = lantern_opc::LazyPackage::open(bytes, &LIMITS).map_err(error)?;
        let lantern = lantern_xlsx::Package::open(bytes, &lantern_xlsx::Limits::default()).map_err(lantern_error)?;
        Ok(Package { opc, lantern, opc_spent: Spent::default(), lantern_spent: Spent::default(), reread: 0, max_total })
    }

    /// Bytes both readers have inflated so far.
    fn spent(&mut self) -> u64 {
        let opc = self.opc_spent.update(self.opc.spent());
        opc.saturating_sub(self.reread).saturating_add(self.lantern_spent.update(self.lantern.opc().spent()))
    }

    /// The reader of sheets, tables and comments, while the package is within its size limit.
    pub(crate) fn lantern(&mut self) -> Result<&mut lantern_xlsx::Package<'a>, IoError> {
        if self.spent() > self.max_total {
            return Err(package_too_large());
        }
        Ok(&mut self.lantern)
    }

    /// Reads a part of at most `maximum` bytes with `read`, within what the package has left.
    fn read_within(
        &mut self,
        maximum: u64,
        read: impl FnOnce(&mut lantern_opc::LazyPackage<'a>, u64) -> Result<Option<Vec<u8>>, lantern_opc::Error>,
    ) -> Result<Option<Vec<u8>>, IoError> {
        let maximum = maximum.min(MAX_PART);
        let left = self.max_total.saturating_sub(self.spent());
        read(&mut self.opc, maximum.min(left)).map_err(|e| match e {
            lantern_opc::Error::PartTooLarge { .. } if left < maximum => package_too_large(),
            e => error(e),
        })
    }

    /// Every part's (normalized) name, sorted.
    #[cfg(test)]
    pub fn names(&self) -> Vec<String> {
        self.opc.names().into_iter().map(str::to_string).collect()
    }

    pub fn has(&self, part: &str) -> bool {
        self.opc.has(part)
    }

    /// Reads a part's bytes; `Ok(None)` when it doesn't exist.
    pub fn read(&mut self, part: &str) -> Result<Option<Vec<u8>>, IoError> {
        self.read_within(MAX_PART, |opc, maximum| opc.read_limited(part, maximum))
    }

    /// [`Package::read`] for a sheet part the sheet reader has already inflated once: it doesn't
    /// count against the package's total again.
    pub fn read_again(&mut self, part: &str) -> Result<Option<Vec<u8>>, IoError> {
        let read = self.opc.read(part).map_err(error)?;
        self.reread = self.reread.saturating_add(read.as_ref().map_or(0, |b| b.len() as u64));
        Ok(read)
    }

    /// Reads a part the reader can do without (the caller warns and goes on when it fails). A read
    /// that fails partway is charged this part's whole allowance instead of ending the package's.
    pub fn read_optional_limited(&mut self, part: &str, maximum: u64) -> Result<Option<Vec<u8>>, IoError> {
        self.read_within(maximum, |opc, maximum| opc.read_optional_limited(part, maximum))
    }

    /// Reads a small metadata part without allowing it to expand to the general part limit.
    pub fn read_limited(&mut self, part: &str, maximum: u64) -> Result<Option<Vec<u8>>, IoError> {
        self.read_within(maximum, |opc, maximum| opc.read_limited(part, maximum))
    }

    pub fn read_xml(&mut self, part: &str) -> Result<Option<El>, IoError> {
        match self.read(part)? {
            Some(b) => xml::parse(&b).map(Some).map_err(|e| prefix(part, e)),
            None => Ok(None),
        }
    }

    /// Relationships of a part (`xl/workbook.xml` → `xl/_rels/workbook.xml.rels`). Missing or
    /// broken rels parts give an empty list.
    pub fn rels(&mut self, part: &str) -> Result<Vec<Rel>, IoError> {
        let rels = self.opc.rels(part).map_err(error)?;
        Ok(rels
            .list
            .into_iter()
            .map(|r| {
                let kind = r.kind().to_string();
                Rel { id: r.id, kind, target: r.target, external: r.external }
            })
            .collect())
    }
}

/// The first part whose declared unpacked size is over [`MAX_PART`], with that size.
pub fn oversized_part(bytes: &[u8]) -> Option<(String, u64)> {
    lantern_opc::declared_oversized(bytes, &LIMITS)
}

fn prefix(part: &str, e: IoError) -> IoError {
    match e {
        IoError::Xml(m) => IoError::Xml(format!("{part}: {m}")),
        o => o,
    }
}

// ---------------------------------------------------------------- writing

/// A zip package being written: every entry deflated, with one fixed timestamp.
pub struct ZipOut {
    zip: lantern_opc::ZipOut,
}

impl ZipOut {
    pub fn new() -> ZipOut {
        ZipOut { zip: lantern_opc::ZipOut::new() }
    }
    pub fn add(&mut self, name: &str, data: &[u8]) -> Result<(), IoError> {
        self.zip.add(name, data, lantern_opc::Compression::Deflate).map_err(error)
    }
    pub fn finish(self) -> Result<Vec<u8>, IoError> {
        self.zip.finish().map_err(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two readers share one total: what one inflates is no longer there for the other.
    #[test]
    fn both_readers_share_one_decompression_budget() {
        const SHEET: &str = "xl/worksheets/sheet1.xml";
        let row = r#"<row r="1"><c r="A1"><v>1</v></c></row>"#;
        let bytes = crate::tests::minimal(&format!("<sheetData>{row}</sheetData>"), &[], "", "");
        let size = |part: &str| Package::open(&bytes).unwrap().read(part).unwrap().unwrap().len() as u64;
        let (sheet, workbook) = (size(SHEET), size("xl/workbook.xml"));
        let opened = Package::open(&bytes).unwrap().spent();

        // Room for both parts.
        let mut pkg = Package::open_within(&bytes, opened + sheet + workbook).unwrap();
        assert!(pkg.lantern().unwrap().opc().read(SHEET).unwrap().is_some());
        assert!(pkg.read("xl/workbook.xml").unwrap().is_some());
        assert_eq!(pkg.spent(), opened + sheet + workbook);
        // The sheet read again for its other content is not charged twice.
        assert!(pkg.read_again(SHEET).unwrap().is_some());
        assert_eq!(pkg.spent(), opened + sheet + workbook);
        assert!(pkg.lantern().is_ok());

        // One byte less: whichever reader comes second is refused.
        let limit = opened + sheet + workbook - 1;
        let mut pkg = Package::open_within(&bytes, limit).unwrap();
        assert!(pkg.lantern().unwrap().opc().read(SHEET).unwrap().is_some());
        assert!(matches!(pkg.read("xl/workbook.xml"), Err(IoError::TooLarge(_))));
        let mut pkg = Package::open_within(&bytes, opened + sheet - 1).unwrap();
        assert!(pkg.lantern().unwrap().opc().read(SHEET).unwrap().is_some());
        assert!(matches!(pkg.lantern(), Err(IoError::TooLarge(_))));
    }

    /// A damaged part ends the reader that met it, not the other one.
    #[test]
    fn a_failed_read_is_charged_as_one_part() {
        let mut spent = Spent::default();
        assert_eq!(spent.update(100), 100);
        assert_eq!(spent.update(MAX_TOTAL), 100 + MAX_PART);
        assert_eq!(spent.update(MAX_TOTAL), 100 + MAX_PART);
    }

    #[test]
    fn resolving() {
        assert_eq!(resolve("xl", "worksheets/sheet1.xml"), "xl/worksheets/sheet1.xml");
        assert_eq!(resolve("xl/worksheets", "../drawings/d1.xml"), "xl/drawings/d1.xml");
        assert_eq!(resolve("xl/worksheets", "/xl/tables/t.xml"), "xl/tables/t.xml");
        assert_eq!(resolve("", "xl/workbook.xml"), "xl/workbook.xml");
        assert_eq!(resolve("a", "../../../x"), "x");
        assert_eq!(split_dir("xl/workbook.xml"), ("xl", "workbook.xml"));
        assert_eq!(split_dir("x.xml"), ("", "x.xml"));
    }
}
