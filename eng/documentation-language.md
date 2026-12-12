# Documentation language

These rules govern durable documentation in `specs/`, `docs/`, `eng/`, and the entry files `AGENTS.md`, `README.md`, `CONTRIBUTING.md`, `CODING_STANDARDS.md`, `CONTEXT.md`, and `SECURITY.md`.

## Language

- Write active prose in English.
- Use short sentences, active voice, American spelling, and stable terms.
- Use ASD-STE100 writing rules as a target; do not claim formal compliance.
- Keep domain terms, identifiers, field names, commands, serialized values, and code symbols in their exact spelling.
- In `specs/`, state facts and defaults in crisp present tense, and use uppercase `MUST`, `MUST NOT`, `MAY`, `SHOULD`, and `SHOULD NOT` for hard invariants, prohibitions, options, and recommendations. Never write lowercase `must`, `may`, or `should` in `specs/`.
- Use lowercase `must`, `may`, and `should` in `docs/`, `eng/`, and entry files.
- State one rule per sentence.
- Write only statements an implementation can be checked against. Apply a value test: keep security boundaries, non-obvious invariants, edge cases, state rules, and product limits; cut UI field-by-field narration, obvious defaults, repetition, code caches, and implementation tours.
- Give each fact one authoritative home. Define a term once in `CONTEXT.md` or the owning spec, never use `_Avoid_` aliases from `CONTEXT.md`, and link to the owner.

## Structure

- State each normative rule once in the form that makes it clearest. Prefer keyed bullets (`- **Key**: rule`), compact tables, pseudocode, or diagrams for rule sets and transitions; keep prose to short conceptual lead-ins or narrative docs like `VISION.md`. Use numbered steps for a linear procedure.
- Product specifications state user-visible behavior. Design specifications state boundaries, invariants, and the trade-offs they protect; they do not mirror product specifications.
- Describe the target state. Record only genuine unimplemented target-contract gaps as single-line bullets in the owning spec's `## Gaps` section; keep non-goals, wishlists, and migration steps in Issues or pull requests.
- Explain product and domain concepts before technical boundaries. Do not turn classes, methods, call chains, schemas, CLI help, CSS tokens, or storage steps into prose.

## Examples and diagrams

- Commands and executable examples must run or parse as written. Keep only examples that remove ambiguity.
- Draw a diagram only when a boundary, ownership relation, dependency, sequence, hierarchy, or state transition is clearer as a picture.
- Store diagrams as rendered text or Mermaid. Use adjacent prose only for constraints the diagram does not express.
- Do not use raw HTML. Use Markdown, short prose, or one concrete example.
