# Send and receive Files

This guide shows a file going to a Bot and a result coming back: a User sends a file in a Chat, the Bot takes it into its own directory inside its Computer's working directory, and the Bot delivers a result as a File. It follows [Quick start](quickstart.md), so the Space, an Admin, the Provider, the Bot, and the Chat already exist.

## What a File is

A File is a file sent in a Chat: an image, a document, a spreadsheet, or anything else. The Space stores it, and it belongs to the Chat it was sent in.

- A Message carries up to 10 Files. Choose several at once in the browser, or repeat `--file` in the CLI, and send them together.
- A File stays in the Chat when the Space restarts, and every client that reads the Message downloads the same File.
- The size limit is in [Limits](#limits), and what a Bot does with a File is in [Let the Bot take and deliver](#let-the-bot-take-and-deliver).

## Send files from the CLI

`--file` sends a file with a Message and waits for the Bot's reply, as `chat send` does. Repeat `--file` to send up to 10 Files in one Message:

```bash
printf 'remember the milk\n' > notes.txt
neha chat send --file notes.txt "Summarize this file."
```

After the reply and the run, the CLI prints a `file` line with the id and name of each File you sent.

The text is optional. A Message can carry Files and no text:

```bash
printf 'buy milk\n' > todo.txt
neha chat send --file todo.txt
```

Without a Primary Bot, several Chats need the Chat or the Bot named, as for any `chat send`:

```bash
BOT_ID=$(neha bot list | awk '$2 == "Scout" {print $1; exit}')
neha chat send --file notes.txt --bot "$BOT_ID" "Summarize this file."
```

The Space records a File as soon as it has the file's bytes; the Message carries it after that. When a Message then fails to send, the File is in the Chat's list already, and `neha chat files` shows it.

Sending the same file to the same Chat again adds no File. The Space answers with the File it already recorded, and the new Message carries that File.

## List and download Files from the CLI

List the Files of a Chat, in the order the Space recorded them. The Primary Bot's Chat, or the only Chat, needs no identifier:

```bash
neha chat files
```

```text
0193...  notes.txt  18 bytes  text/plain
0193...  todo.txt  9 bytes  text/plain
```

Each line shows one File's id, name, size, and media type. `neha chat read <chat-id>` also names a Message's File on a `file` line under the Message.

Download a File:

```bash
FILE_ID=$(neha chat files | awk '$2 == "notes.txt" {print $1; exit}')
neha file get "$FILE_ID"
```

The command prints the path it wrote. Where the File goes follows `--out`:

- Without `--out`, the File is written into the current directory under the name the Space gave it. A file of that name already there is not replaced; the command stops and asks for `--out`.
- With a path that is not an existing directory, the File is written to that path, replacing what is there.
- With an existing directory, the File is written inside it under the name the Space gave it.

```bash
neha file get "$FILE_ID" --out summary.md
```

## Send and download in the browser and desktop app

Open the Chat and select **+** to choose up to 10 Files. You can also drag in Files or paste images. When long names start alike, look for the part that differs, such as the language or version. Select an attachment above the message box to check its full name. Select **×** to remove just that File. Neha sends the original name.

Send the Message as usual, with or without text. A Message with Files shows them in order: one image keeps its natural shape, several images form a group, audio plays in place, a PDF or Word, Excel, or PowerPoint document opens in a preview, and any other File shows a card or row with its name and size. In a browser, every file card and row, image viewer, audio player, document preview, and Bot Library File row keeps its download link. In the Neha desktop app, a File card and a row-style File row (for example in a Board's Library) offer **Open** and **Save as…** instead of a download link; an image's card, document preview, audio player, and image viewer offer them too.

For PNG, JPEG, WebP, and GIF files in a single Chat, consecutive images share a group that folds by the width the Chat gives that group. Below 460 CSS pixels of group width, two images sit slightly staggered with a compare action, and three to ten images show the first three with a **View all N images** action that names the total. Choosing the stack or the action itself only expands the group: it shows every image in two columns in the original order, each labeled with its File name and position, with a **Collapse** action. At 460 pixels or wider, two to four images sit in two columns and five to ten in three columns, directly, with no fold action; a single image keeps its natural shape and has no fold action. The fold state belongs to that Message and image group, so widening a window shows every image without discarding the choice made while narrow, and narrowing it again restores that choice. A failed image falls back to its own download card and breaks the group.

Choose an image in the group to open the original in one viewer for the whole Message, including images from another group in the same Message: use the arrow keys or the on-screen arrows to move between them in their original order. Press **Esc** to close the viewer. Closing returns to the image that opened it, or to the same group's visible action if that image failed while the viewer was open; it never jumps to the foot of the Chat or touches the draft. If you use the keyboard, the outline follows the opened image. In a browser, press **Tab** to reach the download control; other file types download directly. In the Neha desktop app, the image card and the image viewer offer **Open** and **Save as…**. Group Chats, Threads, and task dialogs keep the original image grid and File cards.

In a single Chat, consecutive ordinary documents (PDF, Word, spreadsheet, presentation, plain text, Markdown, CSV, RTF, JSON, or OpenDocument) share one quiet paper list. One to three documents list every row directly with no folder header. Four or more show a light header row with a folder icon, the first two rows, and **View all N files** naming the total. When every name starts with the same short prefix before the spaced middle dot ` · ` (for example `Morning Reading` in `Morning Reading · Student.pdf`), the header names that prefix; otherwise it says **Files**. Choosing the whole header expands every row in place and changes the action to **Collapse**; on a long list the header stays at the top only while its own group is on screen and never hides a focused row. A themed group may shorten row labels by removing the shared prefix and the extension, while the full File name stays on the title, the accessible name, and the download name, and the second line states the real type and size.

Each document row keeps its own actions. A PDF's main area opens the same isolated preview dialog, with a single download control on the right in a browser; a Word, Excel, or PowerPoint row opens that dialog through the Space's on-demand PDF preview. If a document names fonts this device does not have, the preview lists them and says the layout may differ slightly from Microsoft Office. The Space converts the Office file on the machine that runs the Space, so a Space without a managed document engine or a system LibreOffice cannot preview Office files; the preview falls back to the row's download or **Open**/**Save as…** actions and says it cannot be previewed. Other document types show their real actions instead of a made-up preview: download in a browser, or **Open** and **Save as…** in the desktop app. Consecutive Bot Messages in the same Chat that each carry only ordinary documents, from the same Bot and acting User in the same non-empty Run, join one continuous paper list in their first Message when no date or time group, Card, activity row, Automation or run-detail entry, reply quote, or unloaded history gap separates them. Each Message keeps its place and its own Files keep their Message identity; the header appears in the first Message below its date and time, and the later Messages add no second sheet or gap. Total counts are never cut off at ten. Unknown or risky File types, failed previews, and Files whose metadata has not arrived yet stay independent safe rows and later settle into their group when the metadata arrives. When a fourth document arrives in a group, a row you are working in stays visible.

An audio attachment (MP3, M4A, WAV, OGG, WebM, or AAC) plays in the Chat. Play or pause, drag the progress bar, choose `1.0x`, `1.25x`, or `1.5x`, and download the original file. A PDF, Word, Excel, or PowerPoint attachment opens in a preview dialog over the Chat, with its download and desktop-open controls, so you can read it without saving a copy first. When a Model does not read images, the composer says so beside image attachments before you send.

When audio plays while you scroll away from its player, the Chat header shows one control named **Pause** for the actual player, for example **Pause reading.mp3**. With several players playing out of view at once, the header still shows one control, names the count, and pauses each of those off-screen players; players still on screen are not touched. Scrolling the player back into view, pausing, finishing, a playback error, leaving the Chat, or closing the view removes the control. It pauses the real player and never changes its progress, speed, or download.

In a single Chat, a Library or Page File row shows a **Show in conversation** entry with its own name only when exactly one Message loaded in that Chat carries that File id or its Page Card. The entry is separate from the row's open, download, and pin actions. Choosing it opens a folded group when needed, scrolls the real row or Page Card into view, briefly highlights it, and moves keyboard focus there; a Message whose article is only a hidden document continuation lands on its real row. It never guesses by name, time, Bot, or Run, and it offers nothing for a stored-only File, a pending attachment, a Message in another Chat or Thread, or history that has not loaded.

While you are away from the latest Message, one control above the composer reads **Back to latest**, or **New messages** when new Messages arrived while you were reading. A new Message, an image finishing its load, a Run status change, or a sidebar or height change never drags a reader who is reading history; loading an older page is not new news. Choosing the control returns to the foot and follows new Messages again; scrolling near the foot retracts it. The first locate of a visit records one place: **Back to where I was** replaces that latest entry while the place exists, so the two never stack. Returning folds back only groups a locate opened automatically and you did not toggle, restores your original Message and offset after layout changes (or returns to the foot and follows when you were there), and keeps your draft. If the original place is gone, the Chat stays at a readable nearby position, says so, clears the place, and offers **Back to latest**. Switching Chats or leaving clears the place. A notification deep link still lands on the Message it names and is not pulled away by new Messages.

If a Space predates multi-File Messages, the app says it cannot accept several files in one message and keeps them in the composer; the CLI refuses the send instead of recording only the first File.

The reply's Copy button copies formatted text for Word, WPS, and Feishu and clean text without Markdown marks for WeChat. Its menu keeps **Copy Markdown** when you want the source.

**Open** opens the File in the system's default application. A File that could run, such as an executable, script, or installer, is never opened directly: the desktop app shows it in the file manager instead and says **Showed the file in the file manager**. **Save as…** opens a native save dialog and writes a copy where you choose; dismissing the dialog changes nothing. The browser keeps its download links and offers none of these actions.

The Bot's Library lists the Files the Bot delivered; its File rows follow the same desktop and browser rules.

When the file is over the limit or the upload fails, the Chat says so and keeps the Message in the composer.

## Reference a folder by path

To point a Bot at a folder on your computer, drag the folder into the message box. In the Neha desktop app, when the Bot you are writing to (or a Bot member in a Group) works on this computer, the composer inserts the folder's path at the caret as plain text and no File is attached. Otherwise, including in a browser, for a Bot on another computer, or when the path cannot be resolved, nothing is attached and the composer shows one line: **To reference a folder, drag it into the Neha desktop app or paste its path.** You can also type or paste a path.

Attaching, dragging, or pasting a regular file uploads it as a File by default (up to 100 MB). In the Neha desktop app, when the Bot works on this computer, selecting, dropping, or pasting a file larger than 100 MB automatically inserts its local path instead of failing the upload, and holding **Shift** while dragging any file inserts its local path directly so the Bot can read or edit it in place without uploading a copy.

## Export a conversation

To export a full Chat or readable Group as Markdown without spending Model tokens, open the Bot's overview panel (or the Group's More menu) and choose **Export conversation**, or run `neha chat export --out chat.md`.

Inside its own shell, a Bot can also run `neha chat export --out chat.md` for its current Conversation. Ask the Bot directly when you want a custom bundle—such as a Word document, a filtered summary, or a `.zip` package that combines the transcript with Chat Files.

## Let the Bot take and deliver

The Bot works with Files through the `neha` command in its shell, not through File tools. A run's shell already has `NEHA_BOT_TOKEN`, `NEHA_SPACE_URL`, and `NEHA_CHAT`, so these commands work without a sign-in:

- `neha file get <id>` writes a File of the Chat into the Bot's own directory under the File's name; it writes there even when the shell runs in another directory. With `--out`, the shell runs the CLI with its usual write rights.
- `neha file put <path>` uploads a file the shell can read into the Chat without sending a separate Message, and prints its id, name, media type, and size. Use it when the Bot needs a File id for a Card or another reference instead of a standalone Message; add `--json` to print the File record. The media type follows the file extension, so an image keeps `.png`, `.jpg`, `.webp`, or `.gif`.
- `neha chat send --file <path>` sends a file of the Bot's directory to the Chat as a Bot Message, alone or with text.

The Bot's prompt requires it to deliver finished work as a File or Page rather than sending you to a hidden folder under `~/.neha`. It writes directly into a directory you name only when you ask for that.

A Message that carries Files includes one `[File id=<uuid> ...]` line per File; the Bot passes that id to `neha file get`. The Bot never prints or stores its token. When the Bot's Model reads images, an image attached to the latest Message is sent to the Model directly in a standard size, so the Bot does not need `neha file get` just to look at it; it downloads the original only to crop, convert, or otherwise process the file, or to look at an older image.

Create a small file and send it with a request:

```bash
printf 'a,b\n1,2\n' > rows.csv
neha chat send --file rows.csv "Count the rows in the attached file and send me the result as count.csv."
```

The Bot gets `rows.csv` into its own directory, writes `count.csv`, and sends it back with a Bot Message. The Chat then holds both Files; `neha chat files` lists them and `neha file get <file-id> --out count.csv` downloads the result.

The shell commands go through the same approval gate as any other shell command, so a first use or an Ask rule for `shell` covers them. There is no separate File action to approve, and an image the Model reads directly needs no shell action.

## Limits

An action that breaks a limit returns an error to the Model instead of failing the whole run.

- A Message carries at most 10 Files, and a File is at most 100 MB. A larger file is refused before anything is recorded: the CLI stops with an error, the browser rejects it inline in the composer, and a Bot's `chat send --file` fails.
- A Bot reaches only the Files of its own Chat. A File of another Chat is not found.
- A Card image must be a PNG, JPEG, WebP, or GIF File of the same Conversation, and a Card carries at most four images. Another File, a remote image URL, or a File of another Conversation is refused.
- `file get` without `--out` writes inside the Bot's own directory inside its Computer's working directory, whatever the shell's current directory; `--out`, `file put`, and `chat send --file` use paths the shell can already reach, so the shell's own approval and execution rules apply. A process-local Hosted shell reads the machine's system directories and the Computer's working directory, and writes in that working directory and the sandbox's own temporary folders. A worker-backed Hosted shell reads the worker image's files and the Computer's working directory, and writes in that working directory and the container's `/tmp`. A Local shell runs natively as the machine's user, so `--out`, `file put`, and `chat send --file` reach any path that user can, at any depth; the built-in file tools refuse only Neha's own configuration directories. [Computers](computer.md#the-local-computers-working-directory) covers that range.
