# Documentation language

These rules govern durable prose in `specs/`, `docs/`, `eng/`, and the entry files `AGENTS.md`, `README.md`, `README.en.md`, `CONTRIBUTING.md`, `CODING_STANDARDS.md`, `CONTEXT.md`, and `SECURITY.md`. Specification structure, value gates, and anti-code-cache rules live in [specs/AGENTS.md](../specs/AGENTS.md); product documentation rules for `README.md`, `README.en.md`, and `docs/` live in [docs/AGENTS.md](../docs/AGENTS.md).

## Language

- Write durable documentation in English using short sentences, active voice, American spelling, and stable domain terms (`README.md` is Simplified Chinese, paired with English `README.en.md`).
- Use ASD-STE100 writing rules as a target; do not claim formal compliance.
- Keep domain terms, identifiers, field names, commands, serialized values, and code symbols in their exact spelling.
- Use uppercase `MUST`, `MUST NOT`, `MAY`, `SHOULD`, and `SHOULD NOT` in `specs/` for hard invariants, prohibitions, options, and recommendations, and crisp present tense for facts and defaults. Never write lowercase `must`, `may`, or `should` in `specs/`.
- Use lowercase `must`, `may`, and `should` in `docs/`, `eng/`, and entry files.
- State one rule per sentence; cut filler, repetition, and sentences that could be copied unchanged into another project.
- Define each shared term once in [CONTEXT.md](../CONTEXT.md) or the owning spec, never use `_Avoid_` aliases from `CONTEXT.md`, and link to the owner.

## Examples and diagrams

- Commands and executable examples must run or parse as written. Keep only examples that remove ambiguity.
- Draw a diagram only when a boundary, ownership relation, dependency, sequence, hierarchy, or state transition is clearer as a picture.
- Store diagrams as rendered text or Mermaid. Use adjacent prose only for constraints the diagram does not express.
- Do not use raw HTML outside the centered README hero block. Use Markdown, short prose, or one concrete example.
