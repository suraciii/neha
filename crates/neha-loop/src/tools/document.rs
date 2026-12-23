//! The document tools: `document_render`, `document_convert`, and
//! `document_recalculate`.
//!
//! All three are Computer tools the Space loads on demand through the
//! built-in `document` group: an ordinary conversation never carries their
//! schemas. The loop only validates the arguments and shapes them into the
//! one [`Action::Document`] the target Computer receives; the Computer's
//! document engine owns format, path, and engine checks.

use neha::computer::{Action, DocumentOperation};
use serde::Deserialize;
use serde_json::json;

use crate::model::ToolSpec;

use neha::tool::{DOCUMENT_CONVERT, DOCUMENT_RECALCULATE, DOCUMENT_RENDER};

/// The formats `document_convert` writes, in the order the schema lists them.
const CONVERT_FORMATS: [&str; 9] = [
    "pdf", "docx", "odt", "txt", "xlsx", "ods", "csv", "pptx", "odp",
];

/// The workbook formats `document_recalculate` writes.
const RECALCULATE_FORMATS: [&str; 2] = ["xlsx", "ods"];

/// The lowest raster resolution `document_render` accepts.
pub const MIN_RENDER_DPI: u32 = 24;

/// The highest raster resolution `document_render` accepts.
pub const MAX_RENDER_DPI: u32 = 300;

/// Returns the document tool schemas.
///
/// A Run loads these on demand through `load_tools`: they are not part of
/// [`super::specs`], and only a Run whose Bot has the `office` Skill gets the
/// group at all, so every other conversation pays no schema token for them.
#[must_use]
pub fn document_specs() -> Vec<ToolSpec> {
    vec![render_spec(), convert_spec(), recalculate_spec()]
}

/// The schema of `document_render`.
fn render_spec() -> ToolSpec {
    ToolSpec {
        name: DOCUMENT_RENDER.to_owned(),
        description: "Render pages, slides, or worksheet areas of an Office, OpenDocument, \
                      or PDF file as images you can inspect directly. Requires a \
                      vision-capable Model."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "input": {
                    "type": "string",
                    "description": "Path to a doc, docx, odt, xls, xlsx, ods, ppt, pptx, odp, or pdf file; the file is not modified."
                },
                "pages": {
                    "type": "array",
                    "items": {"type": "integer", "minimum": 1},
                    "minItems": 1,
                    "uniqueItems": true,
                    "description": "Distinct 1-based page or slide numbers to render; omit to render all pages within the image limit. Not valid for spreadsheets."
                },
                "sheet": {
                    "type": "string",
                    "description": "Exact worksheet name to render (spreadsheets only); omit to render all visible sheets."
                },
                "range": {
                    "type": "string",
                    "description": "A1 cell range such as A1:H40 (requires sheet). Omit to render the used area."
                },
                "dpi": {
                    "type": "integer",
                    "minimum": MIN_RENDER_DPI,
                    "maximum": MAX_RENDER_DPI,
                    "description": "Raster resolution from 24 to 300; default 144."
                }
            },
            "required": ["input"],
            "additionalProperties": false
        }),
    }
}

/// The schema of `document_convert`.
fn convert_spec() -> ToolSpec {
    ToolSpec {
        name: DOCUMENT_CONVERT.to_owned(),
        description: "Convert an Office or OpenDocument file to another format (including \
                      converting legacy .doc/.ppt/.xls to .docx/.pptx/.xlsx or exporting \
                      to PDF). Leaves the input unchanged."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "input": {
                    "type": "string",
                    "description": "Path to a doc, docx, odt, xls, xlsx, ods, ppt, pptx, or odp file; not modified."
                },
                "format": {
                    "type": "string",
                    "enum": CONVERT_FORMATS,
                    "description": "Target format. Word: pdf, docx, odt, txt. Excel: pdf, xlsx, ods, csv. PowerPoint: pdf, pptx, odp."
                },
                "output": {
                    "type": "string",
                    "description": "Destination path inside the Workspace. Omit to place next to the input with the new extension (never overwrites an existing file unless explicitly requested)."
                },
                "sheet": {
                    "type": "string",
                    "description": "Exact worksheet name for CSV export only; required when the workbook has multiple sheets."
                }
            },
            "required": ["input", "format"],
            "additionalProperties": false
        }),
    }
}

/// The schema of `document_recalculate`.
fn recalculate_spec() -> ToolSpec {
    ToolSpec {
        name: DOCUMENT_RECALCULATE.to_owned(),
        description: "Recalculate all spreadsheet formulas and save a workbook with refreshed \
                      cached values. Leaves the input unchanged."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "input": {
                    "type": "string",
                    "description": "Path to an xls, xlsx, or ods workbook; not modified."
                },
                "format": {
                    "type": "string",
                    "enum": RECALCULATE_FORMATS,
                    "description": "Output workbook format."
                },
                "output": {
                    "type": "string",
                    "description": "Destination path inside the Workspace. Omit to write a recalculated copy alongside the input."
                }
            },
            "required": ["input", "format"],
            "additionalProperties": false
        }),
    }
}

/// Parses the arguments of a `document_render` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RenderArguments {
    input: String,
    #[serde(default)]
    pages: Option<Vec<u32>>,
    #[serde(default)]
    sheet: Option<String>,
    #[serde(default)]
    range: Option<String>,
    #[serde(default)]
    dpi: Option<u32>,
}

/// Parses the arguments of a `document_convert` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConvertArguments {
    input: String,
    format: String,
    #[serde(default)]
    output: Option<String>,
    #[serde(default)]
    sheet: Option<String>,
}

/// Parses the arguments of a `document_recalculate` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecalculateArguments {
    input: String,
    format: String,
    #[serde(default)]
    output: Option<String>,
}

/// Turns one document tool call into a Computer action.
///
/// Every field is judged here, before anything reaches the Computer: a field
/// the schema does not name, a blank path, a format outside the enum, a
/// `pages` list that is empty or repeats a page, a `dpi` outside its range,
/// and a `range` without its `sheet` all fail on the step that made them.
pub(super) fn action(name: &str, arguments: &str) -> Result<Action, String> {
    let operation = match name {
        DOCUMENT_RENDER => render(arguments)?,
        DOCUMENT_CONVERT => convert(arguments)?,
        DOCUMENT_RECALCULATE => recalculate(arguments)?,
        _ => return Err(format!("there is no document tool named {name}")),
    };
    Ok(Action::Document { operation })
}

/// Parses a `document_render` call into its operation.
fn render(arguments: &str) -> Result<DocumentOperation, String> {
    let arguments: RenderArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    let input = check_input(&arguments.input, DOCUMENT_RENDER)?;
    let pages = match arguments.pages {
        None => None,
        Some(pages) if pages.is_empty() => {
            return Err("document_render pages names at least one page".to_owned());
        }
        Some(pages) => {
            let mut seen = std::collections::BTreeSet::new();
            for page in &pages {
                if *page == 0 {
                    return Err("document_render pages are 1-based, so 0 is not a page".to_owned());
                }
                if !seen.insert(*page) {
                    return Err(format!(
                        "document_render pages must be distinct; {page} is repeated"
                    ));
                }
            }
            Some(pages)
        }
    };
    let dpi = match arguments.dpi {
        None => None,
        Some(dpi) if (MIN_RENDER_DPI..=MAX_RENDER_DPI).contains(&dpi) => Some(dpi),
        Some(dpi) => {
            return Err(format!(
                "document_render dpi is between {MIN_RENDER_DPI} and {MAX_RENDER_DPI}, not {dpi}"
            ));
        }
    };
    if arguments.range.is_some() && arguments.sheet.is_none() {
        return Err("document_render range requires sheet".to_owned());
    }
    Ok(DocumentOperation::Render {
        input,
        pages,
        sheet: arguments.sheet,
        range: arguments.range,
        dpi,
    })
}

/// Parses a `document_convert` call into its operation.
fn convert(arguments: &str) -> Result<DocumentOperation, String> {
    let arguments: ConvertArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    let input = check_input(&arguments.input, DOCUMENT_CONVERT)?;
    let format = check_format(DOCUMENT_CONVERT, &arguments.format, &CONVERT_FORMATS)?;
    let output = check_output(arguments.output.as_deref(), DOCUMENT_CONVERT)?;
    Ok(DocumentOperation::Convert {
        input,
        format,
        output,
        sheet: arguments.sheet,
    })
}

/// Parses a `document_recalculate` call into its operation.
fn recalculate(arguments: &str) -> Result<DocumentOperation, String> {
    let arguments: RecalculateArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    let input = check_input(&arguments.input, DOCUMENT_RECALCULATE)?;
    let format = check_format(
        DOCUMENT_RECALCULATE,
        &arguments.format,
        &RECALCULATE_FORMATS,
    )?;
    let output = check_output(arguments.output.as_deref(), DOCUMENT_RECALCULATE)?;
    Ok(DocumentOperation::Recalculate {
        input,
        format,
        output,
    })
}

/// Returns the input path a document call names, bounded like every file
/// tool's path.
fn check_input(input: &str, tool: &str) -> Result<String, String> {
    if input.trim().is_empty() {
        return Err(format!("{tool} needs the input path"));
    }
    super::check_path(input)?;
    Ok(input.to_owned())
}

/// Returns a target `format` once it is one the tool writes.
fn check_format(tool: &str, format: &str, allowed: &[&str]) -> Result<String, String> {
    if allowed.contains(&format) {
        Ok(format.to_owned())
    } else {
        Err(format!(
            "{tool} format must be one of {}",
            allowed.join(", ")
        ))
    }
}

/// Returns the destination path a document call names, when it names one.
fn check_output(output: Option<&str>, tool: &str) -> Result<Option<String>, String> {
    let Some(output) = output else {
        return Ok(None);
    };
    if output.trim().is_empty() {
        return Err(format!("{tool} output names a destination path"));
    }
    super::check_path(output)?;
    Ok(Some(output.to_owned()))
}

#[cfg(test)]
mod tests {
    use neha::computer::Action;
    use neha::tool::{
        DOCUMENT_NAMES, is_document, is_document_convert, is_document_recalculate,
        is_document_render,
    };

    use super::{
        super::{Call, NAMES, is_builtin, is_computer, offers_computer_parameter, parse, specs},
        *,
    };

    #[test]
    fn the_group_carries_the_three_tools_in_order_and_never_by_default() {
        let group = document_specs();
        let declared: Vec<&str> = group.iter().map(|spec| spec.name.as_str()).collect();
        assert_eq!(declared, DOCUMENT_NAMES, "the group order is stable");
        assert_eq!(group.len(), 3);
        for name in DOCUMENT_NAMES {
            assert!(
                !specs().iter().any(|spec| spec.name == name),
                "{name} is loaded on demand, never offered by default"
            );
            assert!(NAMES.contains(&name), "{name} is in the vocabulary");
            assert!(is_builtin(name));
            assert!(is_computer(name), "{name} runs on the Computer");
            assert!(is_document(name));
            assert!(offers_computer_parameter(name), "{name} takes `computer`");
        }
        assert!(is_document_render(DOCUMENT_RENDER));
        assert!(is_document_convert(DOCUMENT_CONVERT));
        assert!(is_document_recalculate(DOCUMENT_RECALCULATE));
        assert!(!is_document("read_file"));
        assert!(!is_document_render(DOCUMENT_CONVERT));
        assert!(!is_document_convert(DOCUMENT_RECALCULATE));
        assert!(!is_document_recalculate(DOCUMENT_RENDER));
        assert!(!is_document(""));
    }

    #[test]
    fn the_schemas_follow_the_plan_verbatim() {
        let specs = document_specs();
        let render = &specs[0];
        assert_eq!(render.name, DOCUMENT_RENDER);
        assert_eq!(
            render.description,
            "Render pages, slides, or worksheet areas of an Office, OpenDocument, or PDF \
             file as images you can inspect directly. Requires a vision-capable Model."
        );
        assert_eq!(render.parameters["type"], "object");
        assert_eq!(render.parameters["additionalProperties"], false);
        assert_eq!(render.parameters["required"], json!(["input"]));
        let properties = render.parameters["properties"].as_object().unwrap();
        assert_eq!(properties.len(), 5, "every render argument has a schema");
        for key in ["input", "pages", "sheet", "range", "dpi"] {
            assert!(
                properties.contains_key(key),
                "document_render declares {key}"
            );
        }
        assert_eq!(
            properties["input"],
            json!({
                "type": "string",
                "description": "Path to a doc, docx, odt, xls, xlsx, ods, ppt, pptx, odp, or pdf file; the file is not modified."
            })
        );
        assert_eq!(
            properties["pages"]["description"],
            "Distinct 1-based page or slide numbers to render; omit to render all pages within the image limit. Not valid for spreadsheets."
        );
        assert_eq!(properties["pages"]["type"], "array");
        assert_eq!(
            properties["pages"]["items"],
            json!({"type": "integer", "minimum": 1})
        );
        assert_eq!(
            properties["sheet"]["description"],
            "Exact worksheet name to render (spreadsheets only); omit to render all visible sheets."
        );
        assert_eq!(
            properties["range"]["description"],
            "A1 cell range such as A1:H40 (requires sheet). Omit to render the used area."
        );
        assert_eq!(
            properties["dpi"],
            json!({
                "type": "integer",
                "minimum": 24,
                "maximum": 300,
                "description": "Raster resolution from 24 to 300; default 144."
            })
        );

        let convert = &specs[1];
        assert_eq!(convert.name, DOCUMENT_CONVERT);
        assert_eq!(
            convert.description,
            "Convert an Office or OpenDocument file to another format (including converting \
             legacy .doc/.ppt/.xls to .docx/.pptx/.xlsx or exporting to PDF). Leaves the \
             input unchanged."
        );
        assert_eq!(convert.parameters["additionalProperties"], false);
        assert_eq!(convert.parameters["required"], json!(["input", "format"]));
        let properties = convert.parameters["properties"].as_object().unwrap();
        assert_eq!(properties.len(), 4, "every convert argument has a schema");
        for key in ["input", "format", "output", "sheet"] {
            assert!(
                properties.contains_key(key),
                "document_convert declares {key}"
            );
        }
        assert_eq!(
            properties["input"]["description"],
            "Path to a doc, docx, odt, xls, xlsx, ods, ppt, pptx, or odp file; not modified."
        );
        assert_eq!(
            properties["format"],
            json!({
                "type": "string",
                "enum": ["pdf", "docx", "odt", "txt", "xlsx", "ods", "csv", "pptx", "odp"],
                "description": "Target format. Word: pdf, docx, odt, txt. Excel: pdf, xlsx, ods, csv. PowerPoint: pdf, pptx, odp."
            })
        );
        assert_eq!(
            properties["output"]["description"],
            "Destination path inside the Workspace. Omit to place next to the input with the new extension (never overwrites an existing file unless explicitly requested)."
        );
        assert_eq!(
            properties["sheet"]["description"],
            "Exact worksheet name for CSV export only; required when the workbook has multiple sheets."
        );

        let recalculate = &specs[2];
        assert_eq!(recalculate.name, DOCUMENT_RECALCULATE);
        assert_eq!(
            recalculate.description,
            "Recalculate all spreadsheet formulas and save a workbook with refreshed cached \
             values. Leaves the input unchanged."
        );
        assert_eq!(recalculate.parameters["additionalProperties"], false);
        assert_eq!(
            recalculate.parameters["required"],
            json!(["input", "format"])
        );
        let properties = recalculate.parameters["properties"].as_object().unwrap();
        assert_eq!(
            properties.len(),
            3,
            "every recalculate argument has a schema"
        );
        for key in ["input", "format", "output"] {
            assert!(
                properties.contains_key(key),
                "document_recalculate declares {key}"
            );
        }
        assert_eq!(
            properties["input"]["description"],
            "Path to an xls, xlsx, or ods workbook; not modified."
        );
        assert_eq!(
            properties["format"],
            json!({
                "type": "string",
                "enum": ["xlsx", "ods"],
                "description": "Output workbook format."
            })
        );
        assert_eq!(
            properties["output"]["description"],
            "Destination path inside the Workspace. Omit to write a recalculated copy alongside the input."
        );
    }

    #[test]
    fn a_render_call_parses_into_its_computer_action() {
        let call = parse(
            DOCUMENT_RENDER,
            &json!({
                "input": "deck.pptx",
                "pages": [2, 1],
                "dpi": 300,
                "sheet": "Q1",
                "range": "A1:H40",
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            call,
            Call::Computer(Action::Document {
                operation: DocumentOperation::Render {
                    input: "deck.pptx".to_owned(),
                    pages: Some(vec![2, 1]),
                    sheet: Some("Q1".to_owned()),
                    range: Some("A1:H40".to_owned()),
                    dpi: Some(300),
                },
            })
        );
        // Every optional field stays absent when the Model omits it: the
        // Computer's engine owns the default page set and resolution.
        assert_eq!(
            parse(DOCUMENT_RENDER, r#"{"input":"out/report.pdf"}"#).unwrap(),
            Call::Computer(Action::Document {
                operation: DocumentOperation::Render {
                    input: "out/report.pdf".to_owned(),
                    pages: None,
                    sheet: None,
                    range: None,
                    dpi: None,
                },
            })
        );
        // The optional target Computer is read by the Space, not the action.
        assert_eq!(
            parse(
                DOCUMENT_RENDER,
                r#"{"input":"report.pdf","computer":"Laptop"}"#
            )
            .unwrap(),
            parse(DOCUMENT_RENDER, r#"{"input":"report.pdf"}"#).unwrap(),
        );
    }

    #[test]
    fn a_render_call_refuses_what_the_schema_rules_out() {
        for arguments in [
            json!({}),
            json!({"input": "   "}),
            json!({"input": "report.pdf", "pages": []}),
            json!({"input": "report.pdf", "pages": [0]}),
            json!({"input": "report.pdf", "pages": [1, 1]}),
            json!({"input": "report.pdf", "pages": [-1]}),
            json!({"input": "report.pdf", "pages": [1.5]}),
            json!({"input": "report.pdf", "pages": "1"}),
            json!({"input": "report.pdf", "dpi": 23}),
            json!({"input": "report.pdf", "dpi": 301}),
            json!({"input": "report.pdf", "dpi": 144.0}),
            json!({"input": "report.pdf", "range": "A1:H40"}),
            json!({"input": "report.pdf", "extra": true}),
            json!({"input": "report.pdf", "format": "pdf"}),
            json!({"input": "x".repeat(4 * 1024 + 1)}),
        ] {
            assert!(
                parse(DOCUMENT_RENDER, &arguments.to_string()).is_err(),
                "the call is refused: {arguments}"
            );
        }
        // The range edges are inclusive and the lowest dpi is accepted.
        assert!(
            parse(
                DOCUMENT_RENDER,
                r#"{"input":"report.pdf","dpi":24,"pages":[1]}"#
            )
            .is_ok()
        );
    }

    #[test]
    fn a_convert_call_parses_into_its_computer_action() {
        let call = parse(
            DOCUMENT_CONVERT,
            &json!({
                "input": "legacy/letter.doc",
                "format": "pdf",
                "output": "out/letter.pdf",
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            call,
            Call::Computer(Action::Document {
                operation: DocumentOperation::Convert {
                    input: "legacy/letter.doc".to_owned(),
                    format: "pdf".to_owned(),
                    output: Some("out/letter.pdf".to_owned()),
                    sheet: None,
                },
            })
        );
        // A CSV export may name its sheet; an omitted destination lets the
        // Computer place the file beside the input.
        assert_eq!(
            parse(
                DOCUMENT_CONVERT,
                r#"{"input":"books.xlsx","format":"csv","sheet":"Q1"}"#
            )
            .unwrap(),
            Call::Computer(Action::Document {
                operation: DocumentOperation::Convert {
                    input: "books.xlsx".to_owned(),
                    format: "csv".to_owned(),
                    output: None,
                    sheet: Some("Q1".to_owned()),
                },
            })
        );
        for format in CONVERT_FORMATS {
            assert!(
                parse(
                    DOCUMENT_CONVERT,
                    &json!({"input": "a.docx", "format": format}).to_string()
                )
                .is_ok(),
                "{format} is a convert format"
            );
        }
        for arguments in [
            json!({"input": "a.docx"}),
            json!({"input": "a.docx", "format": "exe"}),
            json!({"input": "a.docx", "format": "PDF"}),
            json!({"input": "", "format": "pdf"}),
            json!({"input": "a.docx", "format": "pdf", "output": " "}),
            json!({"input": "a.docx", "format": "pdf", "pages": [1]}),
            json!({"input": "a.docx", "format": "pdf", "dpi": 144}),
        ] {
            assert!(
                parse(DOCUMENT_CONVERT, &arguments.to_string()).is_err(),
                "the call is refused: {arguments}"
            );
        }
        // `ods` is a target of both tools, while the recalculate enum stops
        // at the two workbook formats: it refuses every other convert target.
        for format in ["pdf", "docx", "odt", "txt", "csv", "pptx", "odp"] {
            assert!(
                parse(
                    DOCUMENT_RECALCULATE,
                    &json!({"input": "a.xlsx", "format": format}).to_string()
                )
                .is_err(),
                "{format} is not a recalculate format"
            );
        }
    }

    #[test]
    fn a_recalculate_call_parses_into_its_computer_action() {
        assert_eq!(
            parse(
                DOCUMENT_RECALCULATE,
                r#"{"input":"books.xls","format":"xlsx","output":"books-final.xlsx"}"#
            )
            .unwrap(),
            Call::Computer(Action::Document {
                operation: DocumentOperation::Recalculate {
                    input: "books.xls".to_owned(),
                    format: "xlsx".to_owned(),
                    output: Some("books-final.xlsx".to_owned()),
                },
            })
        );
        for arguments in [
            json!({"input": "books.xlsx"}),
            json!({"input": "books.xlsx", "format": "pdf"}),
            json!({"input": "books.xlsx", "format": "csv"}),
            json!({"input": "books.xlsx", "format": "ods", "sheet": "Q1"}),
            json!({"input": "books.xlsx", "format": "ods", "pages": [1]}),
            json!({"input": " ", "format": "ods"}),
            json!({"format": "ods"}),
        ] {
            assert!(
                parse(DOCUMENT_RECALCULATE, &arguments.to_string()).is_err(),
                "the call is refused: {arguments}"
            );
        }
    }

    #[test]
    fn a_document_tool_call_is_a_computer_call() {
        for (name, arguments) in [
            (DOCUMENT_RENDER, json!({"input": "a.pdf"})),
            (
                DOCUMENT_CONVERT,
                json!({"input": "a.docx", "format": "pdf"}),
            ),
            (
                DOCUMENT_RECALCULATE,
                json!({"input": "a.xlsx", "format": "ods"}),
            ),
        ] {
            let Call::Computer(Action::Document { .. }) =
                parse(name, &arguments.to_string()).unwrap()
            else {
                panic!("{name} parses into a Computer document action");
            };
        }
        // A name outside the group never reaches the document parser.
        assert!(super::action("read_file", r#"{"path":"a"}"#).is_err());
    }
}
