# Plugin

## Why

Users want their Bots to reach external services, follow reusable workflows, and drive specialist tools without scattered setup screens or modifying Neha's core. Grouping MCP servers and companion Skills into one Plugin gives every Space one place to browse, install, and govern extensions—while Library gathers the verified Pages and Files Bots produce.

## Why this way

- **Fixed Kernel, data-only Plugins**: Neha's Kernel stays closed and static. Installing a Plugin adds MCP servers and Skills as data without running install hooks or loading dynamic code into the Space.
- **Aligned tools and instructions**: Bundling MCP servers with companion Skills in one Plugin keeps tool schemas paired with the workflow guidance Bots need to use them well.
- **Zero-setup official catalog plus local Skills**: An embedded read-only official Plugin index gives every Space first-party capabilities immediately; Users and Admins can author Space Skills or connect custom MCP servers. An installed official built-in Plugin syncs with each Neha release when its components stay compatible, while an external Plugin keeps its own version until an Admin reviews its update.
- **Deployment-governed catalog**: An Operator sets the Deployment's official catalog, approved indexes and sources, public directory policy, and Deployment OAuth clients in the Control Plane. Every Space reads the current settings without reopening, while the embedded catalog stays a replaceable default.
- **Library as a view**: A Bot's Library and a Board's Library surface authored Pages and Space-held Files directly from the Record. They never create a second file store or leak the internals of a Computer's working directory.

## Principles

- **Owner-scoped credentials and enablement**: Space MCP credentials live in each User's Vault and never reach Bots or Computers. Plugins install at the Space level and enable per Bot; Computer MCP servers stay on their own Computer without Space Vault credentials.
- **Bot-specific MCP identity**: A non-Primary Bot's owner MAY configure a static credential for its Space MCP server, sealed in the Space Vault and preferred over the Acting User's personal credential.
- **Space MCP is remote only**: A Space-side MCP server is remote, reached over HTTP or OAuth; the Space launches no `stdio` server. Stateless scripts belong to Skill scripts, and a resident local tool belongs to Computer MCP, configured on that Computer by its owner.
- **Deployment OAuth clients stay in the Control Plane**: A Deployment OAuth client secret never enters a Space Record, Vault, or Space backup, and only its public metadata is shown. A Space Admin's own client for the same server wins over the Deployment's.
- **Pages are versioned deliverables**: Only the authoring Bot appends Page versions, while the owner controls title, sharing, and deletion; deleting the authoring Bot archives the Page as immutable. Page Cards reference a Page and version without duplicating HTML.
- **A View Card is not a Page**: A View Card (`present_card`) summarizes for a glance in the Message stream, and an Action Card (`present_action`) only opens a typed page. A Page is the complete deliverable a User reads again, versions, exports, and shares.
- **Bounded script execution**: A Hosted Computer runs companion Skill scripts inside its isolation, a Local Computer runs them natively under its owner's policy, and both follow Approval rules. Rendered Pages execute inside strict no-network, no-Space sandboxes.

## User stories

- [S1 · Tell the Bot, and it gets done](USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S2 · Runs on its own schedule](USER-STORIES.md#s2--runs-on-its-own-schedule)
- [S3 · A team in the open](USER-STORIES.md#s3--a-team-in-the-open)
- [S7 · Build a product through your Bot](USER-STORIES.md#s7--build-a-product-through-your-bot)
