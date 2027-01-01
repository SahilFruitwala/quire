//! What a Word document holds, between the page analysis (`layout`) that
//! makes it and the package writer (`write`) that turns it into WordprocessingML
//! (ECMA-376 Part 1). Lengths are points; positions have their origin at the
//! page's top left, y down. Text is as the PDF gave it: the writer escapes it
//! and leaves out what XML can't hold.

/// A whole document.
#[derive(Debug, Default)]
pub(crate) struct Doc {
    pub sections: Vec<Section>,
    pub fonts: Vec<Font>,
    pub pictures: Vec<Picture>,
    pub lists: Vec<List>,
    pub meta: Meta,
}

/// The document's properties; empty strings are left out.
#[derive(Debug, Default)]
pub(crate) struct Meta {
    pub title: String,
    pub author: String,
    pub subject: String,
    pub keywords: String,
    /// `YYYY-MM-DDThh:mm:ssZ`.
    pub created: Option<String>,
    pub modified: Option<String>,
}

/// A font family runs refer to by index.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Font {
    /// The family as Word names it, such as "Times New Roman".
    pub name: String,
    pub serif: bool,
    pub mono: bool,
}

/// An image file; pages refer to it by index, however often it is shown.
#[derive(Debug)]
pub(crate) struct Picture {
    pub data: Vec<u8>,
    pub jpeg: bool,
}

/// A stretch of pages, or part of one, with one page setup and columns.
#[derive(Debug, Default)]
pub(crate) struct Section {
    /// Begins on a new page; otherwise it goes on below the one before.
    pub new_page: bool,
    pub width: f64,
    pub height: f64,
    /// Left, top, right, bottom.
    pub margins: [f64; 4],
    /// From the page's top to the header, and its bottom to the footer.
    pub header_at: f64,
    pub footer_at: f64,
    /// Two or more make text columns; empty is one column.
    pub columns: Vec<Column>,
    /// Vertical writing, right to left.
    pub vertical: bool,
    pub header: Furniture,
    pub footer: Furniture,
    pub numbering: Option<PageNumbers>,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Column {
    pub width: f64,
    /// The space after it; 0 for the last.
    pub gap: f64,
}

/// A header or footer. `even` is set when even pages have another one.
#[derive(Debug, Default)]
pub(crate) struct Furniture {
    pub usual: Vec<Block>,
    pub even: Option<Vec<Block>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PageNumbers {
    pub start: u32,
    pub format: NumberFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NumberFormat {
    Decimal,
    LowerRoman,
    UpperRoman,
    LowerLetter,
    UpperLetter,
}

#[derive(Debug)]
pub(crate) enum Block {
    Paragraph(Paragraph),
    Table(Table),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Align {
    /// The side the text starts on: right for right-to-left paragraphs.
    #[default]
    Start,
    Center,
    End,
    Justify,
}

#[derive(Debug, Default)]
pub(crate) struct Paragraph {
    /// 1 to 6 for a heading.
    pub heading: Option<u8>,
    pub align: Align,
    /// From the start and end edges of the column or cell.
    pub indent: f64,
    pub indent_end: f64,
    /// Of the first line, from `indent`; negative hangs it.
    pub first_line: f64,
    pub before: f64,
    pub after: f64,
    /// The distance from one baseline to the next, kept exactly; `None`
    /// takes what the content needs, as a line with a picture must.
    pub pitch: Option<f64>,
    /// Index into [`Doc::lists`] and the level in it.
    pub list: Option<(usize, u8)>,
    pub tabs: Vec<Tab>,
    pub rtl: bool,
    pub page_break: bool,
    pub shade: Option<u32>,
    /// A rule drawn above and below.
    pub rule_above: Option<Border>,
    pub rule_below: Option<Border>,
    /// Names links lead to: letters, digits and `_`, at most 40, unique.
    pub bookmarks: Vec<String>,
    pub content: Vec<Inline>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Tab {
    /// From the start edge of the column.
    pub at: f64,
    pub kind: TabKind,
    /// Dots lead up to it, as in a table of contents.
    pub dots: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TabKind {
    Start,
    Center,
    End,
}

#[derive(Debug)]
pub(crate) enum Inline {
    Text {
        text: String,
        style: RunStyle,
        link: Option<Link>,
    },
    Tab,
    LineBreak,
    ColumnBreak,
    /// The number of the page it is on.
    PageNumber(RunStyle),
    Picture(Placed),
    /// Text that can't flow with the rest: turned or lying over it.
    Box(TextBox),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Link {
    /// `http`, `https` or `mailto` only.
    Web(String),
    /// One of [`Paragraph::bookmarks`].
    Bookmark(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RunStyle {
    /// Index into [`Doc::fonts`].
    pub font: usize,
    pub size: f64,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// `0xRRGGBB`.
    pub colour: u32,
    pub shade: Option<u32>,
    pub script: Script,
    pub rtl: bool,
    /// How wide its characters are drawn: 1 is as the font has them.
    pub scale: f64,
}

impl Default for RunStyle {
    fn default() -> Self {
        RunStyle {
            font: 0,
            size: 0.0,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            colour: 0,
            shade: None,
            script: Script::default(),
            rtl: false,
            scale: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Script {
    #[default]
    Normal,
    Super,
    Sub,
}

/// A picture on the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Placed {
    /// Index into [`Doc::pictures`].
    pub picture: usize,
    pub width: f64,
    pub height: f64,
    /// `None` is a character of the line.
    pub float: Option<Float>,
}

/// Where a floating picture's top left is on the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Float {
    pub x: f64,
    pub y: f64,
    pub wrap: Wrap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wrap {
    /// Text goes over it.
    Behind,
    /// Text goes round it, and its place is from the column's left and its
    /// paragraph's top, which holds inside a table's cell too.
    Beside,
    /// Text goes round it.
    Square,
}

/// Paragraphs in a box at a place on the page.
#[derive(Debug, Default)]
pub(crate) struct TextBox {
    /// Its rectangle before it is turned about its centre.
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Degrees clockwise.
    pub turn: f64,
    /// Whether its text wraps at its width; single lines must not.
    pub wraps: bool,
    pub paragraphs: Vec<Paragraph>,
}

#[derive(Debug, Default)]
pub(crate) struct Table {
    /// From the start edge of the column.
    pub indent: f64,
    pub before: f64,
    pub widths: Vec<f64>,
    pub rows: Vec<Row>,
}

#[derive(Debug, Default)]
pub(crate) struct Row {
    /// At least this high; it grows with its text.
    pub height: f64,
    /// Repeated at the top of each page the table goes on to.
    pub header: bool,
    /// Cells that begin in this row, by column. A place no cell covers is
    /// left empty by the writer.
    pub cells: Vec<Cell>,
}

#[derive(Debug, Default)]
pub(crate) struct Cell {
    pub column: usize,
    pub column_span: usize,
    pub row_span: usize,
    /// Left, top, right, bottom.
    pub borders: [Option<Border>; 4],
    /// Left, top, right, bottom space inside.
    pub padding: [f64; 4],
    pub shade: Option<u32>,
    pub valign: VAlign,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum VAlign {
    #[default]
    Top,
    Center,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Border {
    pub width: f64,
    pub colour: u32,
}

/// A bulleted or numbered list, with what each level looks like.
#[derive(Debug, Default)]
pub(crate) struct List {
    pub levels: Vec<ListLevel>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ListLevel {
    pub marker: Marker,
    /// Where the text starts, and how far before it the marker does.
    pub indent: f64,
    pub hanging: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Marker {
    Bullet(char),
    Number {
        format: NumberFormat,
        start: u32,
        /// Around the number: "(" and ")", or "" and ".".
        before: String,
        after: String,
    },
}
