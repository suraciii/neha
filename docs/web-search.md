# Web search and page reading

A Bot can look things up on the web and read the text of a page you send it. Two built-in tools carry that work:

| Tool | What it does |
| --- | --- |
| `web_search` | Searches the web for a query and returns a short list of results: title, URL, and excerpt. |
| `web_fetch` | Reads one public web page and returns its title and clean text as Markdown, with pagination for long pages. |

Both tools run on the Space, not on a Computer. A Bot starts a Run, the Model asks for a search or a page, and the result comes back as untrusted web content beside the Bot's answer. Neither tool needs to be installed as a plugin, and neither appears as a manual switch in the composer: the Model decides when to search.

You choose **how** Bots find search results in **Settings → Models**, in the **Web search** fold, and the CLI carries the same settings.

## Choose how Bots search

Open **Settings → Models**, scroll to **Web search**, and expand the line that summarizes the current choice.

| Setting | What happens |
| --- | --- |
| **Automatic** | Picks the cheapest usable search for each Model: a named dedicated provider first when one is set, otherwise free built-in search, then the cheapest dedicated source, then the Model's own search. |
| **Prefer the Model's built-in search** | Uses the Model's own server-side search whenever that Model supports one; otherwise uses an available dedicated source, or only `web_fetch` when none exists. |
| **Off** | Turns off both `web_search` and `web_fetch` for this scope. Bots cannot search the web or read pages; MCP plugins you installed yourself are not affected. |

**Search provider** names where results come from:

- **Automatic** reuses a DeepSeek Provider you already connected (its key, within the same scope) for the standalone DeepSeek Search API, or uses the Model's built-in search. No search key of its own is needed when a DeepSeek Provider is already there.
- **DeepSeek Search** always uses the standalone DeepSeek Search API. Enter a **DeepSeek Search API key** for the Space (an Admin sets this) or for your own private Bots (in the **My models** scope, when the Space allows Personal Providers). The key is stored sealed and is never shown again; the page only says whether a key is saved.

The collapsed line states what this scope is set to, for example `Automatic · DeepSeek Search · key saved` or `Off`. When another scope overrides it (your Personal setting, or a Deployment default), expanding the fold names what Runs you start here actually use. A Member who cannot change the Space setting sees it read-only and is told that only a Space Admin can change it.

**Where to set it:**

- **Space**: **Settings → Models** on the **Space** scope, in **Web search**, for every Bot in the Space. The Space Owner and Admins can save it.
- **Personal**: **Settings → Models → My models**, in **Web search**, for your own Bots in your private chats, when the Space allows Personal Providers. A shared Group or shared Board never uses your Personal setting or key.
- **Deployment**: the Control Plane has no web search setting. If the Deployment already runs an enabled official DeepSeek Provider, a Space without its own search setting can reuse it under Automatic.

The `neha web-search` CLI reads and writes the same settings:

```bash
neha web-search show
neha web-search show --json
neha web-search set-space --mode auto --provider deepseek --api-key-stdin
neha web-search set-personal --mode auto --provider auto
neha web-search set-space --mode off
neha web-search set-space --clear-api-key
```

`--mode` accepts `auto`, `prefer-native`, and `off`; `--provider` accepts `auto` and `deepseek`. A key is read from standard input (`--api-key-stdin`), a file (`--api-key-file PATH`), or `NEHA_WEB_SEARCH_KEY`; it is never a raw command-line argument. Omitting `--mode` or `--provider` keeps the saved value, and omitting every key option keeps the saved key.

## How Automatic picks a source

For each Run, the Space chooses one search supply before the first step; it never offers two search tools at once. If a Provider refuses its built-in search during that Run, the Space stops sending it for the rest of the Run and the next Run plans again:

1. **A dedicated search provider you named** (DeepSeek Search) takes precedence over the Model's own search. It uses the DeepSeek Search API with that scope's key, or a reused DeepSeek Provider key in the same scope. If its key is missing, the Space does not silently fall back to a paid built-in search: the Run gets only `web_fetch` and a note saying the configured search source has no usable key.
2. **Otherwise, free built-in search first.** A Model reached through its official direct host that supports search at no per-search fee (for example DeepSeek through `api.deepseek.com`) uses its own server-side search.
3. **Cheapest paid source before a paid built-in search.** If the Model's built-in search bills per search (OpenAI and Anthropic charge about $10 per 1,000 searches), the Space first uses an available low-cost standalone source — the DeepSeek Search API at $0.75 per 1,000 searches, reusing a DeepSeek Provider key in the same scope, or the Deployment's DeepSeek Provider.
4. **Otherwise the Model's built-in search**, if it supports one.
5. **No search source at all** leaves only `web_fetch`, so a Bot can still read a page you link. The Bot is told not to invent URLs and says plainly that it has no web search.

Built-in search covers the official direct endpoints of the Models Neha knows: DeepSeek (`deepseek_web_search` and `deepseek_read_url`), OpenAI Responses (`web_search`), Anthropic Messages (`web_search`), Alibaba Cloud Qwen, and Zhipu GLM. Moonshot Kimi's standalone search endpoint is not enabled, so Kimi is treated as having no built-in search. A custom endpoint or proxy is not assumed to support a vendor's private search fields.

When a Model has no native page reader (or its reader is not enabled), the Space keeps the built-in `web_fetch`; a Model that can read URLs itself (`deepseek_read_url`) does not get a second page reader.

## What it costs

| Supply | Per-search fee |
| --- | --- |
| DeepSeek built-in search | $0 per search; its tokens count as ordinary Model usage. |
| DeepSeek Search standalone (`web_search`) | $0.75 per 1,000 successful calls, charged per call. |
| OpenAI and Anthropic built-in search | About $10 per 1,000 searches, as the Provider bills it. |
| Alibaba Cloud Qwen and Zhipu GLM built-in search | The request count is recorded, but the per-search fee is not yet priced, so no per-search fee is charged. |
| `web_fetch` | No per-call fee; the text it returns counts as Model input tokens. |

A standalone search writes one `web_search` call to the Usage ledger; the Usage pages and a Run's token breakdown show the `web_search` call kind and the number of web search requests beside the token counters. Built-in search requests arrive with the Model call that made them and are billed with its usage. [Usage and Run limits](usage.md) covers the ledger, quotas, and cost display.

## Privacy, approvals, and untrusted content

Search results and page text come from the open web. Neha treats them as untrusted input:

- **The Run becomes externally tainted.** As soon as a Model reply carries a web search or page read, the Run is marked as having read outside content, before any of that step's tool calls ask for approval. Auto review and approval rules then treat later actions with that context in mind, and a page read to a host not already grounded by your own message, this Run's search results, or pages it read asks for a one-time approval.
- **A tainted Run's new host needs one Allow.** The approval says the action shares your data outside this chat. There is no "Always allow" for that page read: each new host is a single decision. You can Deny it; the Bot continues without that page.
- **A shared Group or Board is fenced from Personal settings.** Only the Space configuration (or Deployment) applies there. Your Personal search key never leaves your own container.
- **Vault secrets stay out of URLs.** A `web_fetch` URL that contains a Vault secret — as written or percent-encoded — is refused, and a URL with embedded credentials is refused. Only `http://` and `https://` are accepted.
- **Loopback and cloud metadata stay unreachable.** Page reads refuse loopback, link-local, and cloud metadata addresses (including their IPv4-mapped IPv6 forms) in every deployment mode, even when the Space allows private endpoints. A hosted multi-Space deployment also refuses private and LAN addresses; a Local Space keeps private, LAN, and Clash Fake-IP addresses reachable for local services. Page reads follow redirects one hop at a time with the same checks (at most five hops), and stop on a cross-host redirect in a tainted Run until you approve the new host.
- **Bounded reads.** A page read stops at 15 seconds and 5 MiB, asks for text only, and declines binary files and PDFs with a clear message (use the Computer's browser or shell tools instead). Long pages are returned in chunks with an offset.
- **Internal calls never search.** Conversation compaction, auto review, and assistant-side model calls run with search disabled, and a search context is never passed to them.
- **The Model is told to cite.** Search results carry a note to use only the returned URLs and never invent links; the Chat's folded activity and the Run details show the query or URL and the source links. A source opens in a new tab only for an `https` URL or an `http` loopback address, so a plain public `http` URL stays visible as text and never becomes a clickable link.

## Read the folded web activity

While a Run works and after it finishes, the activity card and **View process** show what the Bot did without turning the conversation into a log:

- A `web_search` row names its query and says how many sources came back; its folded **Sources** list opens the links, and the run details show them beside the call's input and output.
- A `web_fetch` row names the URL; its folded **Sources** list opens the page it read.
- Built-in searches and page reads the Model ran itself appear as their own rows under the step, with the query or URL and the same source list, so they read beside the tool calls without duplicating them.

The reply's source links and the folded rows use the Space's recorded titles and URLs; a link that is not an `http(s)` URL never enters the list, and a link that does not open in a new tab stays plain text.

## Troubleshooting

- **A Bot says it cannot search the web.** Search is **Off** for the scope, or the Model has no built-in search and no available search source. As a Space Admin, set a search mode under **Settings → Models**, in **Web search**, connect a DeepSeek Provider, or enter a DeepSeek Search key. A Member who cannot configure it is told to ask a Space Admin.
- **A Bot can search some Models but not others.** Built-in search depends on the Model and its endpoint. A custom proxy or a local Model gets no server-side search; connect a DeepSeek Provider so Automatic can reuse the standalone DeepSeek Search API.
- **DeepSeek Search says "no key".** Choose the DeepSeek Search provider and save a key for that scope. Switching back to Automatic keeps the saved key.
- **A page read failed.** Check that the URL is `http://` or `https://`. Loopback and cloud metadata addresses are always refused; a hosted multi-Space deployment refuses private addresses too, while a Local Space keeps private and Fake-IP addresses reachable. 15 seconds and 5 MiB are hard limits; PDFs and binary files are declined. A tainted Run reading a new host needs the one-time approval first.
- **A page read asked for approval.** This is the anti-exfiltration gate: the Run already read outside content and is opening a host it has not grounded. Allow it once, or Deny it.
- **Where did a search charge come from?** Open **Settings → Usage** and read the `Web search` call type and the web search request count, or a Run's token breakdown. Built-in search is billed with the Model call under that Model's pricing; standalone search appears as a `web_search` call.
- **You do not want the Bot to use the web in this Space.** Set the mode to **Off**. It disables both built-in tools for that scope; your own MCP plugins and Computer tools are not affected.

See [Let a Bot work on its Computer](tools.md) for the other built-in tools, [Approvals](approvals.md) for how approval cards and rules work, and [Vault](vault.md) for sealed credentials.
