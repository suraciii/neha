// What the page keeps for a read still on its way to the view.

// How many live Messages and Cards a page keeps for reads still on their way,
// and how many Chats it may keep them for. The newest events are the only ones
// a read in flight can miss; older ones would only grow a map no answer
// retires.
export const LIVE_MESSAGE_LIMIT = 100;

export const LIVE_CARD_LIMIT = 100;

export const LIVE_CHAT_LIMIT = 16;

// What the newest page still keeps for a read on its way. A test hook: the test
// that proves a settled read retires what it merged reads this, because the
// view shows the same row whether or not the copy is still held.
export const liveRetained = { messages: 0, chats: 0 };
