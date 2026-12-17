# Pages

A Page is a durable HTML report a Bot makes for you in a Chat. Unlike a File, a Page has a title, versions, and its own sharing. The Bot writes its content; you own it and decide who reads it.

## Ask for a Page

Ask the Bot for a report in its Chat:

```text
Make me a one-page Q3 report with the numbers in the table and a short summary.
```

The Bot writes the HTML in its Workspace and saves it with `neha page save`. The first save posts a Page Card in the Chat. Choosing the Card opens the Page.

Ask the Bot to update the same Page when the numbers change. It saves a new version, and the Card says **New updates available**. The Card always opens the current version; the Chat itself is not changed.

## Read a Page

On a wide screen the Page fills the main area and Back returns to the Chat. On a phone it fills the screen and the same Back control returns.

A Page runs sandboxed. Its inline styles and scripts work, but it cannot load the network, reach the Space, open forms or popups, or navigate the client. Pages that need a resource from another site cannot use it.

## Share a Page

A new Page in a Chat is private to its owner. A new Page in a Group starts with Group access: every member of that Group can read it.

Choose **Share** in the Page viewer and pick one:

- **Private** — only you.
- **People** — you and the Space members you name.
- **Space** — everyone in the Space.

In a personal Local Space, the Page viewer hides **Share** and the access label; the owner still renames and deletes Pages.

The viewer and `neha page share` offer these three choices, not Group. A Group Page starts on Group access, and choosing Private, People, or Space moves it off Group access; the owner cannot choose Group access from the client.

There is no public link. A person who can read the source Chat does not get the Page automatically, and neither does everyone who can use the Bot. Someone without access sees a private Card with no title.

Sharing takes effect on the next read. Removing someone closes their Page and blocks its HTML.

## Rename or delete

The owner can rename a Page in the viewer. A rename changes the title without adding a version.

Deleting a Page removes it from every reader, revokes its shares, and makes its Cards unavailable. The Space keeps the stored HTML; no reader can reach it.

## In the Bot's Library

Select the Bot's name in the Chat header to open the overview, then choose **Library**. It lists the Pages you can read and the Files the Bot delivered in your Chats. Filter it to All, Pages, Files, or Shared; a personal Local Space omits Shared.

Pin an item to keep it at the top; a pin belongs to your view in this browser, not to the Page or the Space. The remaining rows fall into Today, This week, and Older. Opening a Page from the Library uses the same viewer and its current version.

## From the CLI

```bash
neha page list --bot "$BOT_ID"
neha page show "$PAGE_ID"
neha page share "$PAGE_ID" --people "$USER_ID"
neha page share "$PAGE_ID" --space
neha page share "$PAGE_ID"
neha page rename "$PAGE_ID" "Q3 report"
neha page delete "$PAGE_ID"
```

A User's credential can read and manage a Page. Only a Bot's shell creates or updates its content.

## Limits

- A Page version is at most 2 MiB.
- A title is at most 200 bytes.
- A Page has no public link, no Group sharing, and no older-version viewer.
- The Library has no search.
