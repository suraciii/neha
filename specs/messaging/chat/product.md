# Chat

## Authority

Owned by [messaging](../product.md). A Chat depends on [Message](../message/product.md) for its stream and on [Bot](../../bot/product.md) for who can open one.

## Laws

1. A User has at most one Chat with a Bot.
2. The owner's Chat exists for as long as the Bot does.
3. A Chat shows at most one state at a time.

## Opening a Chat

The owner's Chat is created with the Bot. A User the owner allows opens a Chat with the Bot: the first open creates that Chat, and every later open returns the same one.

A User who is not allowed to use a Bot opens no Chat with it.

When the owner takes the Bot's access away, the Chat the User already had stays in the roster and reads as before. The row says `No longer available`, and the Chat takes no Message. Access that comes back returns the same Chat and lifts the mark.

## The stream

A Chat shows its Messages oldest first, and a new Message appears at the end.

[Group](../group/product.md) shares this stream and the Message routing rules. A Chat keeps its one User and one Bot; Group membership never widens a Chat's readers.

A User sends a Message from the composer at the bottom of the Chat. Every Message in a Chat is for its Bot. A Chat that is no longer available takes no Message.

A User MAY send a Message while the Bot works or waits for the User. A new Message never stops the Bot's Runs.

In Steer mode it joins the Chat's working Run at its next step; in Queue mode, or while the Run waits for the User, it queues behind the Bot's active Runs. A Message that answers an open Question settles it instead, and the same Run continues.

The new Run MAY wait in the queue for the stopped request's in-flight Model answer to land.

A Message that arrives while earlier requests wait in the queue joins the queue behind them.

A Chat keeps its Messages in one stream. It has no Threads, Tasks, or Boards.

## State

A Chat's row in the roster shows one of three states, read from the state [Messaging](../product.md#state) states for every surface.

| State | When it starts | When it ends |
| --- | --- | --- |
| Working | The Bot starts working on a request | The work ends, or the Bot stops for the User |
| Waiting | A Question, an Approval, or a Credential request from the Bot lands | The User answers, stops, or queues another request, or its Approval, Question, or Credential request expires |
| Unread | A Message lands while the User is not looking at the Chat | The User opens the Chat |

The state shows on the Chat's row in the roster: on the Bot's picture, and in words beside the latest Message.

A waiting row names the reason the Bot waits for the User.

Working takes precedence over Unread, and Waiting over both.

## Stopping

A User MAY stop the Bot's current request while it works or waits for the User. Stopping ends the request: it does no more work, and its end is recorded as stopped.

A stopped request leaves no reply. It stops waiting for any open request, and the Chat answers none of them.

A request that only waits in the queue stops nothing: a Message sent to the Chat joins that queue. A Chat with no request in progress has nothing to stop.

## Answering

The User answers a Question or an Approval in the Chat where it landed. A Question's answer is a Message in that Chat, and an Approval's answer is recorded as its decision.

A Bot's question or approval is answered only by the User it acts for.

## End

A Chat ends when its Bot is deleted, and its Messages and Files go with it.
