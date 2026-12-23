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
| **Automatic** | Picks the cheapest usable search for each Model: a dedicated provider set for this Space or Personal scope first when one is set, otherwise free built-in search, then the cheapest dedicated source, then the Model's own search. |
| **Prefer the Model's built-in search** | Uses the Model's own server-side search whenever that Model supports one; otherwise uses an available dedicated source, or only `web_fetch` when none exists. |
| **Off** | Turns off both `web_search` and `web_fetch` for this scope. Bots cannot search the web or read pages; MCP plugins you installed yourself are not affected. |

**Search provider** names where results come from:

- **Automatic** reuses a DeepSeek Provider you already connected (its key, within the same scope) for the standalone DeepSeek Search API, uses the Deployment's hosted search when one is configured, or uses the Model's built-in search. No search key of its own is needed when a DeepSeek Provider is already there.
- **DeepSeek Search** uses the standalone DeepSeek Search API. Enter a **DeepSeek Search API key** for the Space (an Admin sets this) or for your own private Bots (in the **My models** scope, when the Space allows Personal Providers). The key is stored sealed and is never shown again; the page only says whether a key is saved.
- **Tavily** uses the Tavily Search API with a **Tavily API key** saved for this scope. Tavily bills your own Tavily account; Neha records each request with no per-search fee of its own.
- **Brave** uses the Brave Search API with a **Brave Search API key** saved for this scope. Brave bills your own Brave account; Neha records each request with no per-search fee of its own.
- **SearXNG** uses the SearXNG instance at the **Base URL** saved for this scope. Enter an `http://` or `https://` Base URL without embedded credentials; SearXNG needs no API key. A Space that allows private endpoints can reach a private or loopback SearXNG instance, while a Hosted deployment refuses private addresses unless the host is on the Deployment's outbound allowlist. Neha records each request with no per-search fee of its own.

A named provider is a promise. In Automatic mode, a dedicated provider set for this Space or Personal scope is used instead of the Model's built-in search, and the Run does not silently move to another backend. Under Prefer the Model's built-in search, the Model's own search still wins when it is available. If the backend has no usable key or Base URL, the Run keeps `web_fetch` and the Bot says that the configured search source is unavailable.

**Switching backends and keys.** Saving a different provider or a different SearXNG Base URL without entering a new key clears the saved key, so a key is never sent to a backend it was not saved for. In a Space or Personal scope, Automatic and DeepSeek Search share the DeepSeek Search key slot, so switching between those two keeps the saved key; every other change clears it. On a Deployment, changing the provider or Base URL clears the sealed key. Saving SearXNG clears a stored key. The page shows only whether a key is saved, never the key itself; enter the key again for the new provider when it needs one.

**Test** checks the saved configuration for the scope. It calls the saved backend with the saved key or Base URL, then shows the number of results or a safe error message. Save the configuration and key first; Test always reads what is saved. Test records no usage, charges nothing, and does not wait for a cooldown before it calls the saved backend.

The collapsed line states what this scope is set to, for example `Automatic · DeepSeek Search · key saved`, `Automatic · Tavily · no key`, `Automatic · SearXNG · https://search.example.com`, or `Off`. When another scope overrides it (your Personal setting, or a Deployment default), expanding the fold names what Runs you start here actually use. A Member who cannot change the Space setting sees it read-only and is told that only a Space Admin can change it.

**Where to set it:**

- **Space**: **Settings → Models** on the **Space** scope, in **Web search**, for every Bot in the Space. The Space Owner and Admins can save it.
- **Personal**: **Settings → Models → My models**, in **Web search**, for your own Bots in your private chats, when the Space allows Personal Providers. A shared Group or shared Board never uses your Personal setting or key.
- **Deployment**: **Console → Administration → Models**, in **Deployment Web search**. An Operator chooses the **Mode** (Automatic, Prefer the Model's built-in search, or Off), chooses the backend, enters the SearXNG Base URL when needed, saves a dedicated API key for DeepSeek Search, Tavily, or Brave, sets a price in USD per 1,000 searches (`0` means Free), and can **Test** the saved configuration. A Space without its own Web search setting uses the Deployment's. Under **Automatic**, a Deployment backend set to Automatic reuses an enabled official DeepSeek Deployment Provider and ignores a dedicated Deployment key. The page says when the backend reuses the connected DeepSeek Deployment Provider key and offers **Clear key** only when a dedicated Deployment key is saved. **Test** reports that web search is off when the saved Mode is Off.

The `neha web-search` CLI reads and writes the same Space and Personal settings:

```bash
neha web-search show
neha web-search show --json
neha web-search set-space --mode auto --provider deepseek --api-key-stdin
neha web-search set-space --provider tavily --api-key-stdin
neha web-search set-space --provider brave --api-key-stdin
neha web-search set-space --provider searxng --base-url https://search.example.com
neha web-search set-personal --mode auto --provider auto
neha web-search set-space --mode off
neha web-search set-space --clear-api-key
neha web-search test
neha web-search test --personal --json
```

`--mode` accepts `auto`, `prefer-native`, and `off`; `--provider` accepts `auto`, `deepseek`, `tavily`, `brave`, and `searxng`. `--base-url` applies to SearXNG only, and switching to `searxng` requires it. A key is read from standard input (`--api-key-stdin`), a file (`--api-key-file PATH`), or `NEHA_WEB_SEARCH_KEY`; it is never a raw command-line argument. Omitting `--mode` or `--provider` keeps the saved value, and omitting every key option keeps the saved key unless the provider or Base URL changes. `web-search test` exits non-zero when the test fails.

An Operator runs the Deployment settings from the CLI with `neha operator web-search`:

```bash
neha operator web-search show --json
neha operator web-search set --provider tavily --price-per-1k-usd 0.50
neha operator web-search set-key
neha operator web-search clear-key
neha operator web-search test
```

`set` accepts `--mode`, `--provider`, `--base-url`, `--price-per-1k-usd`, and `--free`. The Deployment's mode is inherited by Spaces without their own setting. `set-key` reads the key from `NEHA_WEB_SEARCH_KEY`, `--api-key-stdin`, or `--api-key-file PATH`; it never takes a raw secret flag.

## How Automatic picks a source

Before each Model step, the Space picks one search supply for that step; it never offers two search tools at once. If a Provider rejects the built-in search fields, the Space stops sending them for the rest of the Run and the next step offers the standalone search tools. Under Automatic, if a standalone backend enters a cooldown, a later step can fall back to the Model's built-in search. The plan uses what is available at that step:

1. **A dedicated search provider you named in this Space or Personal scope** (DeepSeek Search, Tavily, Brave, or SearXNG) takes precedence over the Model's own search. It uses that scope's key or Base URL, or a reused DeepSeek Provider key in the same scope for DeepSeek Search. If its key or Base URL is missing, the Run gets only `web_fetch` and a note saying the configured search source has no usable key.
2. **Otherwise, free built-in search first.** A Model reached through an HTTPS endpoint whose vendor supports search at no per-search fee (for example DeepSeek) uses its own server-side search. This also applies when the only dedicated backend is one inherited from the Deployment.
3. **Cheapest paid source before a paid built-in search.** If the Model's built-in search bills per search (OpenAI and Anthropic charge about $10 per 1,000 searches), the Space first uses an available low-cost standalone source — the DeepSeek Search API at $0.75 per 1,000 searches, reusing a DeepSeek Provider key in the same scope, or the Deployment's hosted search. A local Space or Personal DeepSeek key or Provider is used before the Deployment's hosted search.
4. **Otherwise the Model's built-in search**, if it supports one.
5. **No search source at all** leaves only `web_fetch`, so a Bot can still read a page you link or a well-known public site you ask about. The Bot is told not to fabricate deep links or cite unread sources, and suggests enabling web search only when open-ended search is needed.

**Cooldown after provider errors.** When a dedicated backend answers with a rate limit, a server error, a timeout, or a connection failure, the Space stops calling that backend for 30 seconds and doubles the wait on each consecutive failure, up to 5 minutes. A successful call clears the wait. A rejected key or request (HTTP 400, 401, or 403) fails directly without a cooldown. Automatic skips a backend that is cooling down and moves to the next source; a provider you named is not replaced, and its Run gets a clear failure message that the backend is cooling down. `web_fetch` never enters a cooldown.

Built-in search covers HTTPS endpoints whose Provider declares a supported vendor and protocol: DeepSeek (`deepseek_web_search`), OpenAI Responses (`web_search`), Anthropic Messages (`web_search`), Alibaba Cloud Qwen, and Zhipu GLM — including custom HTTPS proxies and relays. On a custom HTTPS proxy, if the endpoint rejects the built-in search fields with HTTP 400 or 422, Neha retries cleanly without them and remembers the refusal for that endpoint and Model so later turns do not resend the rejected fields; if an OpenAI Responses proxy refuses only `max_tool_calls`, Neha retries with `web_search` intact. Plain HTTP endpoints, URLs with embedded credentials, anonymous custom endpoints with no matching vendor, and Moonshot Kimi's separate search API do not receive built-in search fields. DeepSeek's native page reader, `deepseek_read_url`, is enabled only on the official `api.deepseek.com` host (custom HTTPS proxies keep `web_fetch`); it appears as a page-read row and adds no web search request. DeepSeek's `deepseek_web_search` calls count as web search requests. Reusing a DeepSeek Provider's API key for the standalone DeepSeek Search API still requires the official `api.deepseek.com` host.

When a Model has no native page reader (or its reader is not enabled), the Space keeps the built-in `web_fetch`; a Model that can read URLs itself (`deepseek_read_url`) does not get a second page reader. That native read is recorded as a page read and taints the Run like any other web content.

## What it costs

| Supply | Per-search fee |
| --- | --- |
| DeepSeek built-in search | $0 per search; its tokens count as ordinary Model usage. |
| DeepSeek Search standalone (`web_search`) | $0.75 per 1,000 successful calls, charged per call. |
| Tavily and Brave | No Neha fee; your own Tavily or Brave account bills you. The request count is recorded. |
| SearXNG | No per-search fee; the request count is recorded. |
| Deployment hosted search | The Operator's price per 1,000 successful calls, charged to the Space's Deployment credit balance; a price of `0` means Free. |
| OpenAI and Anthropic built-in search | About $10 per 1,000 searches, as the Provider bills it. |
| Alibaba Cloud Qwen and Zhipu GLM built-in search | The request count is recorded, but the per-search fee is not yet priced, so no per-search fee is charged. |
| `web_fetch` | No per-call fee; the text it returns counts as Model input tokens. |

A standalone search writes one `web_search` call to the Usage ledger; the Usage pages and a Run's token breakdown show the `web_search` call kind and the number of web search requests beside the token counters. Built-in search requests arrive with the Model call that made them and are billed with its usage; `deepseek_web_search` counts as a web search request, while `deepseek_read_url` is recorded as a page read with no web search request. A paid Deployment hosted search also debits the Space's credit balance at the Operator's price; a Free (`0`) hosted search records the request without needing a credit balance. A paused or suspended Space still cannot use hosted search. [Usage and Run limits](usage.md) covers the ledger, quotas, and cost display.

## Privacy, approvals, and untrusted content

Search results and page text come from the open web. Neha treats them as untrusted input:

- **The Run becomes externally tainted.** As soon as a Model reply carries a web search or page read, the Run is marked as having read outside content, before any of that step's tool calls ask for approval. Auto review and approval rules then treat later actions with that context in mind, and a page read to a host not already grounded by your own message, this Run's search results, or pages it read asks for a one-time approval.
- **A tainted Run's new host needs one Allow.** The approval says the action shares your data outside this chat. There is no "Always allow" for that page read: each new host is a single decision. You can Deny it; the Bot continues without that page.
- **A shared Group or Board is fenced from Personal settings.** Only the Space configuration (or Deployment) applies there. Your Personal search key never leaves your own container.
- **Search keys stay in headers.** DeepSeek Search, Tavily, and Brave use HTTPS endpoints and send the key in a request header, never in the URL, and they do not follow redirects. The key is sealed at rest and never appears in views, logs, or errors.
- **SearXNG follows the Space's network policy.** Its Base URL must be `http://` or `https://` without embedded credentials. A Space that allows private endpoints can reach a private or loopback SearXNG instance; cloud metadata addresses are always refused and redirects are not followed.
- **Vault secrets stay out of URLs.** A `web_fetch` URL that contains a Vault secret — as written or percent-encoded — is refused, and a URL with embedded credentials is refused. Only `http://` and `https://` are accepted.
- **Loopback and cloud metadata stay unreachable.** Page reads refuse loopback, link-local, and cloud metadata addresses (including their IPv4-mapped IPv6 forms) in every deployment mode, even when the Space allows private endpoints. A hosted multi-Space deployment also refuses private and LAN addresses; a Local Space keeps private, LAN, and Clash Fake-IP addresses reachable for local services. Page reads follow redirects one hop at a time with the same checks (at most five hops), and stop on a cross-host redirect in a tainted Run until you approve the new host.
- **Bounded reads.** A page read stops at 15 seconds and 5 MiB, asks for text only, and declines binary files and PDFs with a clear message (use the Computer's browser or shell tools instead). Long pages are returned in chunks with an offset.
- **Internal calls never search.** Conversation compaction, auto review, and assistant-side model calls run with search disabled, and a search context is never passed to them.
- **The Model is told to cite.** Search results carry a note to use only the returned URLs and never invent links; the Chat's folded activity and the Run details show the query or URL and the source links. A source opens in a new tab only for an `https` URL or an `http` loopback address, so a plain public `http` URL stays visible as text and never becomes a clickable link.

## Read the folded web activity

While a Run works and after it finishes, the activity card and **View process** show what the Bot did without turning the conversation into a log:

- A `web_search` row names its query and says how many sources came back; its folded **Sources** list opens the links, and the run details show them beside the call's input and output.
- A `web_fetch` row names the URL; its folded **Sources** list opens the page it read.
- Built-in searches and page reads the Model ran itself appear as their own rows under the step, with the query or URL and the same source list, so they read beside the tool calls without duplicating them. On DeepSeek, `deepseek_web_search` appears as a search row and `deepseek_read_url` appears as a page-read row.

The reply's source links and the folded rows use the Space's recorded titles and URLs; a link that is not an `http(s)` URL never enters the list, and a link that does not open in a new tab stays plain text.

## Research with search and page reading

Ask a Bot to research a subject and it can search first and read the most relevant pages next. Use `web_search` for discovery — a query and a ranked list of titles, URLs, and excerpts — and `web_fetch` when a result or a link you sent needs the page's actual text. The Model is told to use only URLs that came back from search or from you and to cite those links.

The built-in `web_fetch` is the only tool page-reader path. Neha does not wire a search backend's extraction or crawl feature or a provider's separate page-fetch API into `web_fetch`, so a page read keeps the same checks in every configuration. Every `web_fetch` call refuses Vault secrets in the URL, blocks loopback and cloud-metadata addresses, checks redirects hop by hop, and asks for approval when a tainted Run opens a new host; it carries no per-call fee. A Model's own `deepseek_read_url` read is a page read by the Model: Neha records it as a page read and taints the Run, and the `web_fetch` checks are unchanged.

**Specialized research services.** Providers such as Exa and Firecrawl offer search and extraction APIs beyond the built-in backends. Connect their official MCP server as an MCP server or Plugin — [MCP servers](mcp.md) covers how. Neha does not bundle or preconfigure third-party search credentials; a research Bot can combine the built-in tools with those MCP tools.

## Troubleshooting

- **A Bot says it cannot search the web.** Search is **Off** for the scope, the Model has no built-in search and no available search source, or the named provider has no usable key or Base URL. As a Space Admin, set a search mode under **Settings → Models**, in **Web search**, save the provider's key or Base URL, connect a DeepSeek Provider, or configure Deployment Web search as the Operator. A Member who cannot configure it is told to ask a Space Admin.
- **A Bot can search some Models but not others.** Built-in search depends on the Model, its vendor, and whether its HTTPS endpoint accepts the vendor's built-in search fields. A plain HTTP endpoint, a local Model without a matching vendor, or a proxy that refuses built-in search fields falls back to standalone search or `web_fetch`; connect a DeepSeek Provider or name a dedicated backend so Automatic has a standalone source.
- **A named backend is not used.** In Automatic mode, a provider named in this Space or Personal scope is never replaced by another backend or by the Model's built-in search; under Prefer the Model's built-in search, the Model's own search wins when available. If a named backend has no usable key or Base URL, the Run keeps only `web_fetch` and says so; save a key or Base URL, or switch the provider.
- **Switching the provider cleared the key.** Saving a different provider or a different SearXNG Base URL without a new key removes the old sealed key so it is never sent to a backend it was not saved for. In a Space or Personal scope, Automatic and DeepSeek Search share one slot, so switching between them keeps the key; every other provider change clears it. On a Deployment, changing the provider or Base URL clears the sealed key. Enter the key again for the new provider.
- **DeepSeek Search says "no key".** Choose the DeepSeek Search provider and save a key for that scope. Changing to a different provider removes the saved key (in Space and Personal settings Automatic and DeepSeek Search share one slot), so enter it again for the provider you choose.
- **SearXNG fails.** Check that the Base URL is `http://` or `https://` with no embedded credentials and that the instance answers there. A private address in a Hosted deployment needs the instance's host on the Deployment's outbound allowlist; cloud metadata addresses and redirects are always refused.
- **A provider keeps failing with a cooldown message.** A rate limit, server error, timeout, or connection failure pauses that backend for 30 seconds, doubling to 5 minutes. Automatic moves to the next source; a named provider is not replaced and reports the cooldown. **Test** calls the saved backend without waiting out a cooldown, so use it to check a fix. A rejected key does not start a cooldown.
- **Test failed right after saving.** Test uses the saved configuration and key. Save them first, then run **Test**. A failed Test shows the provider's error message and never the key.
- **A page read failed.** Check that the URL is `http://` or `https://`. Loopback and cloud metadata addresses are always refused; a hosted multi-Space deployment refuses private addresses too, while a Local Space keeps private and Fake-IP addresses reachable. 15 seconds and 5 MiB are hard limits; PDFs and binary files are declined. A tainted Run reading a new host needs the one-time approval first.
- **A page read asked for approval.** This is the anti-exfiltration gate: the Run already read outside content and is opening a host it has not grounded. Allow it once, or Deny it.
- **Where did a search charge come from?** Open **Settings → Usage** and read the `Web search` call type and the web search request count, or a Run's token breakdown. Built-in search is billed with the Model call under that Model's pricing; standalone search appears as a `web_search` call. Tavily, Brave, and SearXNG searches carry no Neha per-search fee, DeepSeek Search charges $0.75 per 1,000, and Deployment hosted searches debit the Space's credit balance at the Operator's price.
- **Deployment hosted search was refused.** A paid hosted backend needs Space credit, and a paused or suspended Space cannot use hosted search. A Free (`0`) price needs no credit. Check the Space's credit and hosted status in the Console, and run the Operator **Test** for the backend.
- **You do not want the Bot to use the web in this Space.** Set the mode to **Off**. It disables both built-in tools for that scope; your own MCP plugins and Computer tools are not affected.

See [Let a Bot work on its Computer](tools.md) for the other built-in tools, [Approvals](approvals.md) for how approval cards and rules work, and [Vault](vault.md) for sealed credentials.
