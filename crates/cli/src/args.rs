//! The command line.

use std::path::PathBuf;

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};

const AFTER_HELP: &str = "\
Page numbers start at 1. RANGES look like 1-3,5,9-7; \"last\" is the last page.
\"-\" reads stdin or writes stdout.

Exit codes:
  0  success
  1  the answer is no: search or redact found nothing, a signature did not
     pass, or --max-size was not reached
  2  error";

/// Work with PDF files.
#[derive(Debug, Parser)]
#[command(name = "quire", version = quire_pdf::version(), after_help = AFTER_HELP)]
pub struct Cli {
    #[command(flatten)]
    pub global: Global,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Args)]
pub struct Global {
    /// Password of encrypted inputs; other users can see it in the process list, so prefer --password-file
    #[arg(
        long,
        global = true,
        value_name = "PW",
        conflicts_with = "password_file",
        allow_hyphen_values = true,
        display_order = 100
    )]
    pub password: Option<String>,
    /// Read the password of encrypted inputs from the first line of a file
    #[arg(long, global = true, value_name = "FILE", display_order = 101)]
    pub password_file: Option<PathBuf>,
    /// Do not print warnings and notes
    #[arg(short, long, global = true, display_order = 102)]
    pub quiet: bool,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Show page count and sizes, metadata and what the file holds
    Info(Info),
    /// Extract text
    Text(Text),
    /// Find text and where it is on the page
    Search(Search),
    /// Turn pages into PNG, JPEG or SVG images
    Render(Render),
    /// Join files, or chosen pages of them
    Merge(Merge),
    /// Keep only some pages, in the order given
    Extract(Extract),
    /// Cut a file into several: -o out.pdf writes out-1.pdf, out-2.pdf, ...
    Split(Split),
    /// Remove pages
    Delete(Delete),
    /// Turn pages
    Rotate(Rotate),
    /// Make a file smaller
    Compress(Compress),
    /// Protect a file with a password
    Encrypt(Encrypt),
    /// Write a file without its encryption
    Decrypt(Decrypt),
    /// Remove text or areas from pages for good
    Redact(Redact),
    /// Check digital signatures
    Verify(Verify),
    /// List form fields
    Fields(Fields),
    /// Fill in form fields
    Fill(Fill),
    /// Make a PDF from images
    FromImages(FromImages),
    /// Rewrite a damaged file
    Repair(Repair),
    /// Convert to a Word document (.docx)
    ToDocx(ToDocx),
}

/// Where a PDF or image goes; always asked for, so no input is overwritten by mistake.
#[derive(Debug, Args)]
pub struct Output {
    /// Output file
    #[arg(short, long, value_name = "FILE")]
    pub output: PathBuf,
}

/// Where text goes; stdout without it.
#[derive(Debug, Args)]
pub struct ReportOutput {
    /// Write to a file instead of stdout
    #[arg(short, long, value_name = "FILE")]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct Pages {
    /// Pages to work on, such as 1-3,5,last [default: all]
    #[arg(short, long, value_name = "RANGES")]
    pub pages: Option<String>,
}

#[derive(Debug, Args)]
pub struct Info {
    /// Input file
    pub input: PathBuf,
    /// Print JSON
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub report: ReportOutput,
}

#[derive(Debug, Args)]
pub struct Text {
    /// Input file
    pub input: PathBuf,
    #[command(flatten)]
    pub pages: Pages,
    /// Kind of output; plain text has a form feed between pages
    #[arg(long, value_enum, default_value = "text")]
    pub format: TextFormat,
    #[command(flatten)]
    pub report: ReportOutput,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum TextFormat {
    Text,
    Html,
    Json,
}

#[derive(Debug, Args)]
pub struct Search {
    /// Input file
    pub input: PathBuf,
    /// Text to find
    pub query: String,
    #[command(flatten)]
    pub pages: Pages,
    /// Match upper and lower case exactly
    #[arg(long)]
    pub case_sensitive: bool,
    /// Print JSON
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub report: ReportOutput,
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("size").args(["dpi", "width", "height"])))]
pub struct Render {
    /// Input file
    pub input: PathBuf,
    #[command(flatten)]
    pub output: Output,
    #[command(flatten)]
    pub pages: Pages,
    /// Image format [default: from the output's extension]
    #[arg(long, value_enum)]
    pub format: Option<ImageFormat>,
    /// Dots per inch [default: 150]
    #[arg(long, value_parser = positive)]
    pub dpi: Option<f64>,
    /// Width in pixels
    #[arg(long, value_name = "PX", value_parser = clap::value_parser!(u32).range(1..))]
    pub width: Option<u32>,
    /// Height in pixels
    #[arg(long, value_name = "PX", value_parser = clap::value_parser!(u32).range(1..))]
    pub height: Option<u32>,
    /// JPEG quality, 1-100 [default: 85]
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=100))]
    pub quality: Option<u8>,
    /// Render in gray
    #[arg(long)]
    pub gray: bool,
    /// Leave the background transparent (PNG only)
    #[arg(long)]
    pub transparent: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ImageFormat {
    Png,
    #[value(alias = "jpg")]
    Jpeg,
    Svg,
}

#[derive(Debug, Args)]
pub struct Merge {
    /// Input files; end one in :RANGES to take only those pages (a.pdf:1-3,5)
    #[arg(required = true)]
    pub inputs: Vec<PathBuf>,
    #[command(flatten)]
    pub output: Output,
    /// Add a bookmark for each input, titled with its file name
    #[arg(long)]
    pub bookmarks: bool,
}

#[derive(Debug, Args)]
pub struct Extract {
    /// Input file
    pub input: PathBuf,
    /// Pages to keep, such as 3,1-2
    #[arg(value_name = "PAGES")]
    pub ranges: String,
    #[command(flatten)]
    pub output: Output,
}

#[derive(Debug, Args)]
pub struct Split {
    /// Input file
    pub input: PathBuf,
    #[command(flatten)]
    pub output: Output,
    /// Pages per file
    #[arg(long, value_name = "N", default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    pub every: u32,
}

#[derive(Debug, Args)]
pub struct Delete {
    /// Input file
    pub input: PathBuf,
    /// Pages to remove
    #[arg(value_name = "PAGES")]
    pub ranges: String,
    #[command(flatten)]
    pub output: Output,
}

#[derive(Debug, Args)]
pub struct Rotate {
    /// Input file
    pub input: PathBuf,
    /// Clockwise turn, a multiple of 90, added to each page's own; may be negative
    #[arg(allow_negative_numbers = true)]
    pub degrees: i64,
    #[command(flatten)]
    pub output: Output,
    #[command(flatten)]
    pub pages: Pages,
}

#[derive(Debug, Args)]
pub struct Compress {
    /// Input file
    pub input: PathBuf,
    #[command(flatten)]
    pub output: Output,
    /// Also re-encode images, losing some quality
    #[arg(long)]
    pub lossy: bool,
    /// JPEG quality for --lossy, 1-100 [default: 75]
    #[arg(long, requires = "lossy", value_parser = clap::value_parser!(u8).range(1..=100))]
    pub quality: Option<u8>,
    /// Highest image resolution for --lossy [default: 150]
    #[arg(long, value_name = "N", requires = "lossy", value_parser = clap::value_parser!(u32).range(1..))]
    pub dpi: Option<u32>,
    /// Turn images and content gray (with --lossy or --max-size)
    #[arg(long)]
    pub gray: bool,
    /// Lose only as much quality as needed to fit, in bytes or with K or M (1024 based)
    #[arg(long, value_name = "SIZE", conflicts_with = "lossy", value_parser = size)]
    pub max_size: Option<u64>,
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("new_password").required(true).multiple(true).args([
    "user_password",
    "user_password_file",
    "owner_password",
    "owner_password_file",
])))]
pub struct Encrypt {
    /// Input file
    pub input: PathBuf,
    #[command(flatten)]
    pub output: Output,
    /// Password to open the file; other users can see it in the process list
    #[arg(
        long,
        value_name = "PW",
        conflicts_with = "user_password_file",
        allow_hyphen_values = true
    )]
    pub user_password: Option<String>,
    /// Read the user password from the first line of a file
    #[arg(long, value_name = "FILE")]
    pub user_password_file: Option<PathBuf>,
    /// Password that lifts the restrictions; other users can see it in the process list
    #[arg(
        long,
        value_name = "PW",
        conflicts_with = "owner_password_file",
        allow_hyphen_values = true
    )]
    pub owner_password: Option<String>,
    /// Read the owner password from the first line of a file
    #[arg(long, value_name = "FILE")]
    pub owner_password_file: Option<PathBuf>,
    /// Use AES-128 instead of AES-256, for old readers
    #[arg(long)]
    pub aes128: bool,
    /// What readers should not allow without the owner password
    #[arg(long, value_enum, value_delimiter = ',', value_name = "LIST")]
    pub deny: Vec<Deny>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Deny {
    Print,
    Modify,
    Copy,
    Annotate,
    FillForms,
    Assemble,
}

#[derive(Debug, Args)]
pub struct Decrypt {
    /// Input file
    pub input: PathBuf,
    #[command(flatten)]
    pub output: Output,
}

const REDACT_HELP: &str = "\
Only page content is changed. Text that is also in the metadata, bookmarks, form
fields or annotations gets a warning. Attachments and text inside images are not
searched.";

#[derive(Debug, Args)]
#[command(
    after_help = REDACT_HELP,
    group(ArgGroup::new("target").required(true).multiple(true).args(["text", "area"]))
)]
pub struct Redact {
    /// Input file
    pub input: PathBuf,
    #[command(flatten)]
    pub output: Output,
    /// Remove every occurrence of this text; may be repeated
    #[arg(long, value_name = "T", allow_hyphen_values = true)]
    pub text: Vec<String>,
    /// Remove everything in a box, as search prints it: points from the top left; may be repeated
    #[arg(long, value_name = "PAGE:X0,Y0,X1,Y1", value_parser = area)]
    pub area: Vec<Area>,
    /// Pages to look for --text on [default: all]
    #[arg(short, long, value_name = "RANGES", requires = "text")]
    pub pages: Option<String>,
    /// Match upper and lower case of --text exactly
    #[arg(long, requires = "text")]
    pub case_sensitive: bool,
    /// Leave the removed areas blank instead of black
    #[arg(long)]
    pub no_box: bool,
}

/// A box on a page, as `--area` gives it.
#[derive(Debug, Clone, Copy)]
pub struct Area {
    /// 1-based.
    pub page: usize,
    pub corners: [f64; 4],
}

#[derive(Debug, Args)]
pub struct Verify {
    /// Input file
    pub input: PathBuf,
    /// Trusted root certificates, PEM or DER; may be repeated
    #[arg(long, value_name = "PEM_OR_DER")]
    pub roots: Vec<PathBuf>,
    /// Time the certificates must be valid at [default: now]
    #[arg(long, value_name = "UNIX_SECONDS", requires = "roots")]
    pub at: Option<i64>,
    /// Print JSON
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub report: ReportOutput,
}

#[derive(Debug, Args)]
pub struct Fields {
    /// Input file
    pub input: PathBuf,
    /// Print JSON
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub report: ReportOutput,
}

#[derive(Debug, Args)]
pub struct Fill {
    /// Input file
    pub input: PathBuf,
    #[command(flatten)]
    pub output: Output,
    /// Field and value; repeat a list box's name to select several
    #[arg(long, value_name = "NAME=VALUE", required = true, value_parser = assignment)]
    pub set: Vec<(String, String)>,
    /// Draw all fields into the pages, so they can no longer be edited
    #[arg(long)]
    pub flatten: bool,
}

#[derive(Debug, Args)]
pub struct FromImages {
    /// Image files, one page each
    #[arg(required = true)]
    pub images: Vec<PathBuf>,
    #[command(flatten)]
    pub output: Output,
    /// Paper to fit each image on; "image" makes the page the image's size
    #[arg(long, value_enum, default_value = "image")]
    pub page_size: Paper,
    /// Margin around each image, in points
    #[arg(long, value_name = "PT", default_value_t = 0.0)]
    pub margin: f64,
    /// Resolution of images that don't state one
    #[arg(long, value_name = "N", default_value_t = 96.0, value_parser = positive)]
    pub dpi: f64,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Paper {
    Image,
    A4,
    Letter,
}

#[derive(Debug, Args)]
pub struct Repair {
    /// Input file
    pub input: PathBuf,
    #[command(flatten)]
    pub output: Output,
}

#[derive(Debug, Args)]
pub struct ToDocx {
    /// Input file
    pub input: PathBuf,
    #[command(flatten)]
    pub output: Output,
    #[command(flatten)]
    pub pages: Pages,
    /// Text that flows, pages laid out as they look, or a choice for each page
    #[arg(long, value_enum, default_value = "auto")]
    pub mode: Layout,
    /// Let the text run on instead of starting each page on a new one
    #[arg(long)]
    pub no_page_breaks: bool,
    /// Leave page headers and footers in the text
    #[arg(long)]
    pub no_headers: bool,
    /// Also find tables with no lines
    #[arg(long)]
    pub borderless: bool,
    /// Name every font as the PDF does, not a common stand-in
    #[arg(long)]
    pub keep_fonts: bool,
    /// Resolution of the parts that become pictures, 36-600 [default: 200]
    #[arg(long, value_name = "N", value_parser = positive)]
    pub dpi: Option<f64>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Layout {
    Auto,
    Flow,
    Fixed,
}

fn positive(s: &str) -> Result<f64, String> {
    s.parse()
        .ok()
        .filter(|v: &f64| v.is_finite() && *v > 0.0)
        .ok_or_else(|| "expected a number above 0".to_owned())
}

/// Bytes, or `K` or `M` of 1024.
fn size(s: &str) -> Result<u64, String> {
    let (digits, unit) = match s.strip_suffix(['k', 'K']) {
        Some(digits) => (digits, 1 << 10),
        None => match s.strip_suffix(['m', 'M']) {
            Some(digits) => (digits, 1 << 20),
            None => (s, 1),
        },
    };
    digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(unit))
        .filter(|&n| n > 0)
        .ok_or_else(|| "expected a size such as 500000, 800K or 2M".to_owned())
}

fn area(s: &str) -> Result<Area, String> {
    let bad = || "expected PAGE:X0,Y0,X1,Y1, such as 1:72,90,200,104".to_owned();
    let (page, numbers) = s.split_once(':').ok_or_else(bad)?;
    let page = page.parse().map_err(|_| bad())?;
    let numbers: Vec<f64> = numbers
        .split(',')
        .map(|n| n.trim().parse().ok().filter(|v: &f64| v.is_finite()))
        .collect::<Option<_>>()
        .ok_or_else(bad)?;
    let corners: [f64; 4] = numbers.try_into().map_err(|_| bad())?;
    let [x0, y0, x1, y1] = corners;
    if x0 == x1 || y0 == y1 {
        return Err("the box has no area".to_owned());
    }
    Ok(Area { page, corners })
}

fn assignment(s: &str) -> Result<(String, String), String> {
    let (name, value) = s.split_once('=').ok_or("expected NAME=VALUE")?;
    Ok((name.to_owned(), value.to_owned()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn definition_is_sound() {
        Cli::command().debug_assert();
    }

    #[test]
    fn sizes() {
        assert_eq!(size("12"), Ok(12));
        assert_eq!(size("2k"), Ok(2048));
        assert_eq!(size("1M"), Ok(1 << 20));
        assert!(size("0").is_err());
        assert!(size("K").is_err());
        assert!(size("99999999999999999999M").is_err());
    }
}
