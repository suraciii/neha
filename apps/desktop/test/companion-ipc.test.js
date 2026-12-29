// Companion window roles: each document may invoke only the actions its own
// page sends. Bar, Orb, and Picker actions are enumerated from their UI.
const assert = require("node:assert/strict");
const { test } = require("node:test");

const { CHANNELS } = require("../src/ipc-channels");
const createIpc = require("../src/ipc");

const ACTIONS = {
  bar: [
    "cancelDictation closeBar endBarDrag moveBar openChat openExternal openMain openSettings",
    "pickerCancel pickerOpenSettings pickerRemoveContext pickerToggle resetBarPosition resizeBar",
    "selectBot sendMessage setBarDictating setBarDrafting setBarPinned startBarDrag startVoice",
    "setVoiceMuted stopReply stopVoice switchSpace transcribeDictation",
  ]
    .join(" ")
    .split(" "),
  orb: "moveOrb openOrbMenu saveOrbPosition startOrbDrag toggleBarFromOrb".split(" "),
  picker:
    "pickerCancel pickerHover pickerSelect pickerSelectRect pickerStep setPickerDragging".split(
      " ",
    ),
};

function createCompanionIpc() {
  const handlers = new Map();
  const handled = [];
  const senders = {};
  for (const role of ["bar", "orb", "picker"]) {
    const frame = {
      url: `neha://ui/companion-${role}.html?locale=en&displayId=7`,
      processId: 10,
      routingId: 20,
      isDestroyed: () => false,
    };
    const webContents = { isDestroyed: () => false, mainFrame: frame, send: () => {} };
    senders[role] = { webContents, event: { sender: webContents, senderFrame: frame } };
  }
  const companions = new Map(
    Object.entries(senders).map(([role, sender]) => [sender.webContents, role]),
  );
  const ipc = createIpc({
    ctx: {
      UI_SCHEME: "neha",
      spaces: new Map(),
      companionWindowRole: (sender) => companions.get(sender) ?? null,
      companionStateView: () => ({ active: true }),
      handleCompanionAction: (action) => {
        handled.push(action.type);
        return { ok: true };
      },
      log: () => {},
    },
    electron: { ipcMain: { handle: (channel, handler) => handlers.set(channel, handler) } },
    lib: { URL },
  });
  ipc.registerIpc();
  return { handlers, handled, senders };
}

test("each companion window may invoke only the actions its page sends", () => {
  const { handlers, handled, senders } = createCompanionIpc();
  const act = handlers.get(CHANNELS.companionAction);
  const allTypes = [...new Set(Object.values(ACTIONS).flat())];
  for (const [role, sender] of Object.entries(senders)) {
    for (const type of allTypes) {
      assert.deepEqual(
        act(sender.event, { type }),
        { ok: ACTIONS[role].includes(type) },
        `${role} cannot invoke ${type}`,
      );
    }
    assert.deepEqual(act(sender.event, { type: "openBar" }), { ok: false });
  }
  assert.equal(
    handled.length,
    Object.values(ACTIONS).reduce((total, list) => total + list.length, 0),
  );
});

test("companion state IPC accepts every companion role and refuses foreign frames", () => {
  const { handlers, senders } = createCompanionIpc();
  const state = handlers.get(CHANNELS.companionState);
  for (const sender of Object.values(senders)) {
    assert.deepEqual(state(sender.event), { active: true });
  }

  const orb = senders.orb.event;
  orb.senderFrame.url = senders.bar.event.senderFrame.url;
  assert.equal(state(orb), null);
  assert.deepEqual(handlers.get(CHANNELS.companionAction)(orb, { type: "sendMessage" }), {
    ok: false,
  });

  const frame = {
    url: "neha://ui/companion-bar.html",
    processId: 1,
    routingId: 1,
    isDestroyed: () => false,
  };
  const webContents = { isDestroyed: () => false, mainFrame: frame, send: () => {} };
  const foreign = { sender: webContents, senderFrame: frame };
  assert.equal(state(foreign), null);
  assert.deepEqual(handlers.get(CHANNELS.companionAction)(foreign, { type: "sendMessage" }), {
    ok: false,
  });
});
