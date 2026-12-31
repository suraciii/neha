// Local Computer control.
//
// One controller per Space owns that Space's daemon, pairing transaction, login
// watcher, driver state, and status. Pairings live in the CLI-owned computer
// table; this module never writes it. This composition entry wires the policies,
// controller registry, pairing flow, and daemon runner; their union is the
// shell surface the composition root assigns to ctx.

const { MANIFEST: OFFICE_ENGINE_MANIFEST } = require("./office-engine");
const policies = require("./computer/policies");
const { createComputerControllers } = require("./computer/controllers");
const { createComputerPairing } = require("./computer/pairing");
const { createComputerDaemon } = require("./computer/daemon");

/** @typedef {import("./computer/policies").ComputerController} ComputerController */
/** @typedef {import("./computer/policies").Cookie} Cookie */
/** @typedef {import("./computer/policies").PairingRequest} PairingRequest */
/** @typedef {import("./computer/policies").PairingSession} PairingSession */

/**
 * @param {import("./shell-context").ShellDeps} deps
 */
function createComputer({ ctx, electron, lib }) {
  const { app } = electron;
  const { OFFICE_RUNTIME_MANIFEST, ensureOfficeEngine, ensureOfficeRuntime, path, process } = lib;

  const officeRuntime = policies.createOfficeRuntimeScheduler({
    ctx,
    app,
    path,
    process,
    ensure: ensureOfficeRuntime,
    manifest: OFFICE_RUNTIME_MANIFEST,
  });
  // The document engine shares the runtime's chain and switch. Its installer
  // is injected by main.js like the runtime's; a caller that injects none
  // simply never schedules it.
  const officeEngine = ensureOfficeEngine
    ? policies.createOfficeEngineScheduler({
        ctx,
        app,
        path,
        process,
        ensure: ensureOfficeEngine,
        manifest: OFFICE_ENGINE_MANIFEST,
      })
    : undefined;

  /** Queues the runtime install and then the engine install behind it. */
  function scheduleOfficeInstalls() {
    officeRuntime.schedule();
    officeEngine?.schedule();
  }

  /** Cancels the in-flight runtime and engine installs with fresh signals. */
  function cancelOfficeInstalls() {
    officeRuntime.cancel();
    officeEngine?.cancel();
  }

  const controllers = createComputerControllers({
    ctx,
    electron,
    lib,
    scheduleOfficeInstalls,
  });
  const pairing = createComputerPairing({
    ctx,
    electron,
    lib,
    controllers,
    scheduleOfficeInstalls,
  });
  const daemon = createComputerDaemon({
    ctx,
    electron,
    lib,
    controllers,
    noteCredentialRejected: pairing.noteCredentialRejected,
  });

  return {
    activeComputerState: controllers.activeComputerState,
    aggregateComputerStatus: controllers.aggregateComputerStatus,
    aggregateDriverState: controllers.aggregateDriverState,
    beginLocalComputerPairing: pairing.beginLocalComputerPairing,
    cancelOfficeRuntime: cancelOfficeInstalls,
    computerController: controllers.computerController,
    computerRestartDelay: controllers.computerRestartDelay,
    computerSpaceVisibility: controllers.computerSpaceVisibility,
    computerWorkspaceFor: controllers.computerWorkspaceFor,
    connectLocalComputer: pairing.connectLocalComputer,
    controllerBusy: controllers.controllerBusy,
    controllerDaemonLive: controllers.controllerDaemonLive,
    controllerInUse: policies.controllerInUse,
    controllerOnline: policies.controllerOnline,
    emitComputerState: pairing.emitComputerState,
    finishLocalComputerPairing: pairing.finishLocalComputerPairing,
    forgetComputerController: controllers.forgetComputerController,
    forgetOwnedPairing: controllers.forgetOwnedPairing,
    installDriver: controllers.installDriver,
    localComputerStatusForPage: daemon.localComputerStatusForPage,
    pairingCancelled: pairing.pairingCancelled,
    pairingFor: controllers.pairingFor,
    pairingKeyFor: controllers.pairingKeyFor,
    pairingState: pairing.pairingState,
    rekeyController: controllers.rekeyController,
    requestIsLive: pairing.requestIsLive,
    requestTicket: pairing.requestTicket,
    restartControllerDaemon: controllers.restartControllerDaemon,
    resumeComputerControllers: controllers.resumeComputerControllers,
    resumeLocalComputer: controllers.resumeLocalComputer,
    retryLocalComputer: pairing.retryLocalComputer,
    retryRemoteComputer: pairing.retryRemoteComputer,
    runLocalComputer: daemon.runLocalComputer,
    runPairing: pairing.runPairing,
    sessionCookieName: pairing.sessionCookieName,
    sessionIsLive: pairing.sessionIsLive,
    setControllerStatus: controllers.setControllerStatus,
    showLocalStartFailure: controllers.showLocalStartFailure,
    spaceOriginFor: controllers.spaceOriginFor,
    stalePairing: pairing.stalePairing,
    startControllerDaemon: daemon.startControllerDaemon,
    startLocalComputer: pairing.startLocalComputer,
    startSavedComputerControllers: controllers.startSavedComputerControllers,
    stopAllLocalComputers: controllers.stopAllLocalComputers,
    stopController: controllers.stopController,
    wait: pairing.wait,
    waitForLocalComputerApproval: pairing.waitForLocalComputerApproval,
    watchForLocalLogin: pairing.watchForLocalLogin,
    workspaceConflict: daemon.workspaceConflict,
    writeTicketFile: pairing.writeTicketFile,
  };
}

module.exports = Object.assign(createComputer, {
  aggregateComputerStatus: policies.aggregateComputerStatus,
  aggregateDriverState: policies.aggregateDriverState,
  computerRestartDelay: policies.computerRestartDelay,
  controllerAwaitingUpdate: policies.controllerAwaitingUpdate,
  controllerInUse: policies.controllerInUse,
  controllerOnline: policies.controllerOnline,
  createOfficeEngineScheduler: policies.createOfficeEngineScheduler,
  createOfficeRuntimeScheduler: policies.createOfficeRuntimeScheduler,
  daemonStartFailure: policies.daemonStartFailure,
});
