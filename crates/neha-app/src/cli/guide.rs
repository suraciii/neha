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
    /// The guide to print, such as `neha:collaboration`; omit to list them.
    #[arg(value_name = "NAME", value_parser = parse_name)]
    name: Option<String>,
}

/// Runs `neha guide`.
pub(super) fn run(command: Guide) -> Result<()> {
    print!("{}", rendered(command.name.as_deref())?);
    Ok(())
}

/// Parses one guide name, refusing one this build does not embed.
fn parse_name(name: &str) -> Result<String> {
    find(name)?;
    Ok(name.to_owned())
}

/// Returns the embedded guide with this exact name.
fn find(name: &str) -> Result<&'static guides::Guide> {
    guides::get(name)
        .ok_or_else(|| anyhow!("unknown guide {name:?}; the guides are {}", guide_names()))
}

/// The built-in names, as one list for an error message.
fn guide_names() -> String {
    guides::GUIDES
        .iter()
        .map(|guide| guide.name)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The text one invocation prints: every guide's index line, or one body.
fn rendered(name: Option<&str>) -> Result<String> {
    let Some(name) = name else {
        let mut text = String::new();
        for guide in guides::GUIDES {
            text.push_str(guide.name);
            text.push_str(" — ");
            text.push_str(guide.description);
            text.push('\n');
        }
        return Ok(text);
    };
    Ok(body_text(find(name)?.body))
}

/// The exact body, followed by one newline.
fn body_text(body: &str) -> String {
    let mut text = body.to_owned();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use neha::guides;

    use super::super::{Cli, Top};
    use super::{Guide, body_text, rendered};

    /// Parses a CLI command line.
    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    #[test]
    fn the_guide_command_takes_an_optional_built_in_name() {
        assert!(matches!(
            parse(&["guide"]),
            Top::Guide(Guide { name: None })
        ));
        match parse(&["guide", "neha:collaboration"]) {
            Top::Guide(Guide { name }) => {
                assert_eq!(name.as_deref(), Some("neha:collaboration"));
            }
            _ => panic!("a guide name"),
        }
    }

    #[test]
    fn an_unknown_or_unprefixed_name_lists_every_built_in_guide() {
        for line in [
            &["guide", "collaboration"][..],
            &["guide", "neha:missing"][..],
        ] {
            let error = Cli::try_parse_from(std::iter::once("neha").chain(line.iter().copied()))
                .err()
                .expect("the name is not a built-in guide");
            let text = error.to_string();
            for guide in guides::GUIDES {
                assert!(text.contains(guide.name), "{text}");
            }
        }
        assert!(rendered(Some("neha:missing")).is_err());
    }

    #[test]
    fn the_index_prints_one_name_and_description_per_guide() {
        let text = rendered(None).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), guides::GUIDES.len());
        for (line, guide) in lines.iter().zip(guides::GUIDES) {
            assert_eq!(*line, format!("{} — {}", guide.name, guide.description));
        }
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn a_body_is_printed_verbatim_and_ends_with_one_newline() {
        for guide in guides::GUIDES {
            let text = rendered(Some(guide.name)).unwrap();
            assert!(
                text.starts_with(guide.body),
                "{} keeps its body",
                guide.name
            );
            assert_eq!(
                text.len(),
                guide.body.len() + usize::from(!guide.body.ends_with('\n')),
                "{} gains at most its newline",
                guide.name
            );
        }
        // A body that already ends with a newline keeps it; one that does not
        // gains exactly one. Other bytes, including non-ASCII, pass through.
        assert_eq!(body_text("# Guide\n"), "# Guide\n");
        assert_eq!(body_text("# Guide"), "# Guide\n");
        assert_eq!(body_text("# Guide\n\n"), "# Guide\n\n");
        assert_eq!(body_text("记住 — naïve 📌"), "记住 — naïve 📌\n");
    }
}
