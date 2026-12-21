# User stories

The concrete moments Neha exists for: the start of concrete → abstract → concrete. Each story names what it exercises and opens with prompts the User can paste. These are analysis context, not work items: they carry no status or priority.

Each topic specification links back to the stories it serves.

## Everyday work in Chat

### S1 · Tell the Bot, and it gets done

As someone using a computer, I want to tell my Bot what I need in plain language, so that everyday work finishes in one Chat without setup or a Board.

This is the default experience for every User: teachers, travelers, photographers, and builders alike.

- Exercises:
  - Chat
  - Bot
  - Computer
  - File
  - Page
  - Plugin (tools, MCP, Skills)
  - Approval
- Starter:
  - "Turn these physics exam error stats into a 10-slide review deck and an interactive practice Page for my students."
  - "Sort the RAW photos on my desktop by shoot time and flag the blurry shots."
  - "Plan a quiet weekend in Hangzhou and suggest three lakeside coffee shops."
  - "My laptop fan runs at full speed since the update. Find out why and fix it."
  - "Book me a flight to Shanghai next Tuesday morning, and show me before paying."

### S2 · Runs on its own schedule

As a User with recurring work or a condition to watch, I want to tell my Bot once when to act, so that it runs on its own and pings me only when it matters.

- Exercises:
  - Schedule
  - Watcher
  - Notification
  - Memory
- Starter:
  - "Every Friday afternoon, summarize my week's lesson notes into one Page."
  - "Watch Osaka round-trip flights next month and tell me if the price drops below 1,500 RMB."
  - "Check the Western Sichuan mountain weather every morning this week and alert me if clear skies open up."
  - "Watch staging, and tell me if the error rate stays above 1% for five minutes."

## Collaboration and Boards

### S3 · A team in the open

As a User with a multi-stage job, I want to put several Bots in one Group, so that discussion and Handoffs happen where everyone can see them.

- Exercises:
  - Group
  - Thread
  - Canvas
  - Handoff
- Starter:
  - "@Researcher gather the sources; @Writer draft it; @Reviewer check it against the sources."

### S5 · Open a Board when work grows

As a User whose work splits into parallel tracks over several days, I want to open a Board solo or with teammates, so that Tasks, Canvas notes, and a shared Library stay together until I archive it.

A User starts in Chat and opens a Board only when conversation alone stops scaling. Even after a Board exists, the User can drop stray ideas to their Primary Bot and let it route them to the right Board.

- Exercises:
  - Board
  - Primary Bot
  - Task
  - Canvas
  - Library
  - Archive
- Starter:
  - "This 10-day Kansai trip has flights, hotels, visas, and daily routes moving in parallel. Open a Board for it and share it with Alex."
  - "Open a Board for my autumn physics course so the syllabus, unit Tasks, slide decks, and practice Pages stay in one place."
  - "Open a Board for our Western Sichuan autumn shoot: scouting, gear checklist, weather watch, and selected photos."
  - "Drop this ramen shop link onto my Kansai trip Board and summarize what is still blocking us across all my Boards."

## Building products through your Bot

### S7 · Build a product through your Bot

As someone building a product without managing terminals or raw code, I want my Bot to align the plan, drive coding agents on a Computer, and verify the running app before showing me the result.

The Bot stays close to the human and handles non-code work and routing across Boards. For code reading, investigation, and editing, it drives installed coding agents (such as `dsh`, `pi`, Claude Code, Codex, Antigravity, or OpenCode) rather than touching source code directly.

- Exercises:
  - Primary Bot
  - Board
  - Task
  - Subagent
  - Skill
  - Computer
  - Screen
  - Page
  - Question
- Starter:
  - "I want a small coffee-brewing timer and recipe tracker for mobile. Align the spec with me first, then open a Board and have `codex` or `pi` build it."
  - "Run the app yourself, test every flow from the Canvas checklist, fix what breaks, and send me screenshots or a live Screen to try."
  - "A friend says the timer needs an end-of-brew chime. Route that to the coffee app Board and queue the change."

## Machines I own

### S4 · A Bot on every machine I own

As a User with several machines, I want a Bot that lives on each one and learns it, so that I can get things done on any of them from anywhere.

A Bot's actions run on a Hosted Computer or on a Local Computer a User controls; on the Local one, its files, logins, and installed software are the machine's own. The User reaches it from any client, watches or takes control when offered, and lets it keep working when the client is closed.

- Exercises:
  - Bot
  - Computer
  - Hosted Space
  - Phone client
  - Memory
  - File
  - Screen
  - Approval
- Starter:
  - "You manage `web-1`. Learn its layout, and keep away from production data."
  - "Start the large video export on my home workstation and send me the finished clip."
  - "Send me the Q4 deck from my home PC."
  - "Pull the last hour of logs from the API service and find what broke."

### S6 · A Bot that starts working on this PC

As a User at my PC, I want to create a Bot on the Local Computer, so that I can ask for a report, a script, or a local repair without setting up a working directory first.

The Bot starts in its own folder in the machine's working directory.

- Exercises:
  - Bot
  - Computer
  - Working directory
  - File
- Starter:
  - "Create a Bot on this PC, then write this up as a one-page report and send it to me as a File."
  - "Make a script that sorts the files in your working directory."
  - "Show me where you keep your files."
