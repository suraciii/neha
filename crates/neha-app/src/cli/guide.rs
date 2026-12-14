//! The offline `neha guide` command: read-only guides compiled into this build.
//!
//! Nothing here loads a credential or touches the Space. The bodies come from
//! `neha::guides`, which `include_str!` puts in the binary, so a Bot's shell
//! can pull context before it has a token.

use anyhow::{Result, anyhow};
use clap::Args;
use neha::guides;

/// The options `neha guide` takes.
#[derive(Args)]
pub(super) struct Guide {
    /// The guide or reference to print, such as `neha:doc` or `computers`; omit to list them.
    #[arg(value_name = "NAME", value_parser = parse_name)]
    name: Option<String>,
}

/// Runs `neha guide`.
pub(super) fn run(command: Guide) -> Result<()> {
    print!("{}", rendered(command.name.as_deref())?);
    Ok(())
}

/// Parses one guide or reference name, refusing one this build does not embed.
fn parse_name(name: &str) -> Result<String> {
    find_topic(name)?;
    Ok(name.to_owned())
}

/// Resolves the guide or reference with this exact name.
fn find_topic(name: &str) -> Result<guides::GuideTopic> {
    guides::find_topic(name).ok_or_else(|| {
        anyhow!(
            "unknown guide or reference {name:?}; use one of: {}",
            guides::topic_names().join(", ")
        )
    })
}

/// The text one invocation prints: the index, or one guide or reference.
fn rendered(name: Option<&str>) -> Result<String> {
    let Some(name) = name else {
        return Ok(guides::index_text());
    };
    Ok(guides::topic_text(find_topic(name)?))
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use neha::guides;

    use super::super::{Cli, Top};
    use super::{Guide, rendered};

    /// The exact body, followed by one newline.
    fn body_text(body: &str) -> String {
        let mut text = body.to_owned();
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text
    }

    /// Parses a CLI command line.
    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    #[test]
    fn the_guide_command_takes_an_optional_guide_or_reference() {
        assert!(matches!(
            parse(&["guide"]),
            Top::Guide(Guide { name: None })
        ));
        for name in ["neha:doc", "computers", "collaboration", "primary-bot"] {
            match parse(&["guide", name]) {
                Top::Guide(Guide { name: parsed }) => {
                    assert_eq!(parsed.as_deref(), Some(name));
                }
                _ => panic!("a guide or reference name: {name}"),
            }
        }
    }

    #[test]
    fn an_unknown_name_lists_the_guide_and_every_reference() {
        for line in [&["guide", "missing"][..], &["guide", "neha:missing"][..]] {
            let error = Cli::try_parse_from(std::iter::once("neha").chain(line.iter().copied()))
                .err()
                .expect("the name is not a built-in guide or reference");
            let text = error.to_string();
            assert!(text.contains(guides::DOC.name), "{text}");
            for reference in guides::DOC.references {
                assert!(text.contains(reference.name), "{text}");
            }
        }
        assert!(rendered(Some("neha:missing")).is_err());
        assert!(rendered(Some("missing")).is_err());
    }

    #[test]
    fn the_index_prints_the_guide_then_each_reference_and_a_usage_line() {
        let text = rendered(None).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[0],
            format!("{} — {}", guides::DOC.name, guides::DOC.description)
        );
        assert_eq!(lines.len(), 1 + guides::DOC.references.len() + 1);
        for (line, reference) in lines[1..].iter().zip(guides::DOC.references) {
            assert_eq!(
                *line,
                format!("  {}: {}", reference.name, reference.description)
            );
        }
        let usage = lines.last().unwrap();
        assert!(usage.contains("neha guide"), "{usage}");
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn the_guide_prints_its_body_and_reference_list() {
        let text = rendered(Some("neha:doc")).unwrap();
        assert!(
            text.starts_with(guides::DOC.body),
            "neha:doc keeps its index body"
        );
        for reference in guides::DOC.references {
            assert!(
                text.contains(&format!(
                    "- {}: {}\n",
                    reference.name, reference.description
                )),
                "{} is listed",
                reference.name
            );
        }
        assert_eq!(
            text,
            guides::topic_text(guides::GuideTopic::Guide(&guides::DOC))
        );
    }

    #[test]
    fn a_reference_body_is_printed_verbatim_and_ends_with_one_newline() {
        for reference in guides::DOC.references {
            let text = rendered(Some(reference.name)).unwrap();
            assert!(
                text.starts_with(reference.body),
                "{} keeps its body",
                reference.name
            );
            assert_eq!(
                text.len(),
                reference.body.len() + usize::from(!reference.body.ends_with('\n')),
                "{} gains at most its newline",
                reference.name
            );
            assert_eq!(text, body_text(reference.body));
        }
        // A body that already ends with a newline keeps it; one that does not
        // gains exactly one. Other bytes, including non-ASCII, pass through.
        assert_eq!(body_text("# Guide\n"), "# Guide\n");
        assert_eq!(body_text("# Guide"), "# Guide\n");
        assert_eq!(body_text("# Guide\n\n"), "# Guide\n\n");
        assert_eq!(body_text("记住 — naïve 📌"), "记住 — naïve 📌\n");
    }
}
