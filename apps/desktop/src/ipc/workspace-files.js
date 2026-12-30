// Space page Workspace and File IPC: the native folder picker, dropped-folder
// verification, and opening, saving, and exporting the Space's own Files.

const { CHANNELS } = require("../ipc-channels");
const {
  CONTROL_CHARACTERS,
  MAX_DOWNLOAD_BYTES,
  MAX_SPACE_EXPORT_BYTES,
  isOpenableFileName,
  isPathInside,
  isSafeBotFolderName,
  isValidFileId,
  safeFileName,
} = require("./helpers");

/** @typedef {import("electron").IpcMainInvokeEvent} IpcInvokeEvent */

/**
 * @param {import("./runtime").IpcRuntime} runtime
 */
function registerWorkspaceFilesIpc(runtime) {
  const {
    ctx,
    ipcMain,
    dialog,
    shell,
    fs,
    path,
    randomBytes,
    mayOpenFolderPickerNow,
    mayUseSpaceFilesNow,
    authoritativeWorkspace,
    workspaceMountProblem,
    openedFilesRoot,
    ensurePrivateDirectory,
    writeDownload,
    downloadSpaceFile,
    downloadSpaceExport,
    downloadChatExport,
    chatExportFileName,
    spaceExportFileName,
    messageOf,
  } = runtime;

  // A Space page's native folder picker. Only the Local Space and a Space
  // paired to this machine open the dialog; every other page gets `null`
  // without one appearing. The page never names a starting folder.
  let folderPickerOpen = false;
  ipcMain.handle(CHANNELS.pickLocalFolder, async (/** @type {IpcInvokeEvent} */ event) => {
    const key = ctx.keyOf(event.sender);
    if (key === null || !mayOpenFolderPickerNow(/** @type {IpcInvokeEvent} */ event, key))
      return null;
    // One native dialog at a time: a second request while the first is open
    // answers null instead of stacking dialogs over the same window.
    if (folderPickerOpen) return null;
    folderPickerOpen = true;
    try {
      /** @type {import("electron").OpenDialogOptions} */
      const options = { properties: ["openDirectory"] };
      const result = ctx.mainWindow
        ? await dialog.showOpenDialog(ctx.mainWindow, options)
        : await dialog.showOpenDialog(options);
      if (result.canceled) return null;
      // The window may switch Spaces, the page may navigate to another origin,
      // and the Native dialog itself takes time: return a path only when the
      // same sender still holds its authorization.
      if (!mayOpenFolderPickerNow(/** @type {IpcInvokeEvent} */ event, key)) return null;
      return result.filePaths?.[0] ?? null;
    } catch (error) {
      ctx.log("the folder picker could not open:", messageOf(error));
      return null;
    } finally {
      folderPickerOpen = false;
    }
  });

  // A Space page's limited access to this computer's folders and its own
  // Files. The page never names a local path: `openLocalWorkspace` reads the
  // Space's saved Workspace and only accepts one bot-directory segment;
  // `verifyDroppedFolder` checks a path the preload resolved from a dropped
  // File; File open and Save As reach only this page's own origin.
  ipcMain.handle(
    CHANNELS.openLocalWorkspace,
    async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ botFolder) => {
      const key = ctx.keyOf(event.sender);
      if (key === null || !mayOpenFolderPickerNow(/** @type {IpcInvokeEvent} */ event, key)) {
        return { ok: false, error: "This page cannot open folders on this computer." };
      }
      const workspace = authoritativeWorkspace(key);
      if (workspace === null || !path.isAbsolute(workspace)) {
        return { ok: false, error: "This Space has no working directory on this computer." };
      }
      let target = workspace;
      if (botFolder !== undefined && botFolder !== null) {
        if (!isSafeBotFolderName(botFolder)) {
          return { ok: false, error: "That folder name is not allowed." };
        }
        target = path.join(workspace, botFolder);
      }
      // Check the drive or mount point before creating anything: an unplugged
      // drive must not leave an empty directory on the system disk.
      const missing = workspaceMountProblem(workspace);
      if (missing !== null) return { ok: false, error: missing };
      let realWorkspace;
      let realTarget;
      try {
        fs.mkdirSync(target, { recursive: true });
        realWorkspace = fs.realpathSync(workspace);
        realTarget = fs.realpathSync(target);
      } catch (error) {
        ctx.log("the working directory could not be opened:", messageOf(error));
        return { ok: false, error: "That folder could not be opened." };
      }
      // A link inside the Workspace that points elsewhere would open a folder
      // the pairing never gave this Space. Resolve both and compare.
      if (!isPathInside(realWorkspace, realTarget)) {
        return { ok: false, error: "That folder is outside the working directory." };
      }
      let stats;
      try {
        stats = fs.statSync(realTarget);
      } catch (error) {
        ctx.log("the working directory could not be read:", messageOf(error));
        return { ok: false, error: "That folder could not be opened." };
      }
      if (!stats.isDirectory()) {
        return { ok: false, error: "That folder could not be opened." };
      }
      let openError;
      try {
        openError = await shell.openPath(realTarget);
      } catch (error) {
        ctx.log("the working directory could not be shown:", messageOf(error));
        return { ok: false, error: "That folder could not be opened." };
      }
      if (typeof openError === "string" && openError !== "") {
        ctx.log("the working directory could not be shown:", openError);
        return { ok: false, error: "That folder could not be opened." };
      }
      return { ok: true };
    },
  );

  // The preload resolves a dropped File's path with `webUtils` and sends it
  // here for verification. The answer is the path only when it is a directory
  // this Space's page may see; every refusal is null.
  ipcMain.handle(
    CHANNELS.verifyDroppedFolder,
    (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ candidate) => {
      const key = ctx.keyOf(event.sender);
      if (key === null || !mayOpenFolderPickerNow(/** @type {IpcInvokeEvent} */ event, key))
        return null;
      if (typeof candidate !== "string" || candidate === "") return null;
      if (!path.isAbsolute(candidate) || CONTROL_CHARACTERS.test(candidate)) return null;
      try {
        return fs.statSync(candidate).isDirectory() ? candidate : null;
      } catch {
        return null;
      }
    },
  );

  // Same trust boundary as `verifyDroppedFolder`, for referencing a regular
  // local file by path (oversized files or explicit Shift-drop on Local Computers).
  ipcMain.handle(
    CHANNELS.verifyDroppedFile,
    (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ candidate) => {
      const key = ctx.keyOf(event.sender);
      if (key === null || !mayOpenFolderPickerNow(/** @type {IpcInvokeEvent} */ event, key))
        return null;
      if (typeof candidate !== "string" || candidate === "") return null;
      if (!path.isAbsolute(candidate) || CONTROL_CHARACTERS.test(candidate)) return null;
      try {
        return fs.statSync(candidate).isFile() ? candidate : null;
      } catch {
        return null;
      }
    },
  );

  // A File the Space's own session may read: `fileId` is a canonical entity id
  // and `fileName` is only a display name. Only whitelisted document/media
  // names are handed to the system; everything else is revealed in the file
  // manager. One open runs at a time.
  let openFileOpen = false;
  ipcMain.handle(
    CHANNELS.openSpaceFile,
    async (
      /** @type {IpcInvokeEvent} */ event,
      /** @type {unknown} */ fileId,
      /** @type {unknown} */ fileName,
    ) => {
      const key = ctx.keyOf(event.sender);
      if (key === null || !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)) {
        return { ok: false, error: "This page cannot open files from this Space." };
      }
      if (!isValidFileId(fileId)) {
        return { ok: false, error: "That file is not available." };
      }
      if (openFileOpen) {
        return { ok: false, error: "Another file is already opening." };
      }
      openFileOpen = true;
      try {
        const displayName = typeof fileName === "string" ? fileName : "";
        const safeName = safeFileName(displayName);
        const openable = isOpenableFileName(displayName) && isOpenableFileName(safeName);
        let downloaded;
        try {
          downloaded = await downloadSpaceFile(/** @type {IpcInvokeEvent} */ event, key, fileId);
        } catch (error) {
          ctx.log("a Space File could not be downloaded:", messageOf(error));
          return { ok: false, error: "That file could not be downloaded." };
        }
        let localPath;
        let attemptDirectory;
        try {
          const root = openedFilesRoot();
          ensurePrivateDirectory(root);
          const fileDirectory = path.join(root, fileId);
          ensurePrivateDirectory(fileDirectory);
          // Each open gets its own attempt directory. Earlier copies may still
          // be open in another app (Windows refuses to replace them) and stay
          // untouched; only this attempt is removed on failure.
          attemptDirectory = path.join(fileDirectory, randomBytes(8).toString("hex"));
          ensurePrivateDirectory(attemptDirectory);
          localPath = path.join(attemptDirectory, safeName);
          const temporary = path.join(
            attemptDirectory,
            `.neha-${randomBytes(8).toString("hex")}.tmp`,
          );
          await writeDownload(downloaded.response, temporary, downloaded.signal);
          // The download can take a while: the page may have switched Space or
          // navigated, and its frame may be gone. Re-check before the file
          // becomes visible; a refusal removes only this attempt's directory.
          if (
            ctx.keyOf(event.sender) !== key ||
            !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)
          ) {
            try {
              fs.rmSync(attemptDirectory, { recursive: true, force: true });
            } catch {}
            return { ok: false, error: "This page cannot open files from this Space." };
          }
          fs.renameSync(temporary, localPath);
        } catch (error) {
          try {
            if (attemptDirectory) fs.rmSync(attemptDirectory, { recursive: true, force: true });
          } catch {}
          ctx.log("a Space File could not be saved for opening:", messageOf(error));
          return { ok: false, error: "That file could not be opened." };
        }
        // Re-check before opening or revealing: the page can lose its Space
        // while the download is written.
        if (
          ctx.keyOf(event.sender) !== key ||
          !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)
        ) {
          try {
            fs.rmSync(attemptDirectory, { recursive: true, force: true });
          } catch {}
          return { ok: false, error: "This page cannot open files from this Space." };
        }
        if (!openable) {
          try {
            shell.showItemInFolder(localPath);
          } catch (error) {
            ctx.log("a Space File could not be revealed:", messageOf(error));
            return { ok: false, error: "That file could not be opened." };
          }
          return { ok: true, revealed: true };
        }
        let openError;
        try {
          openError = await shell.openPath(localPath);
        } catch (error) {
          ctx.log("a Space File could not be opened:", messageOf(error));
          return { ok: false, error: "That file could not be opened." };
        }
        if (typeof openError === "string" && openError !== "") {
          ctx.log("a Space File could not be opened:", openError);
          return { ok: false, error: "That file could not be opened." };
        }
        return { ok: true };
      } finally {
        openFileOpen = false;
      }
    },
  );

  // The same File written where the User chooses. One save dialog at a time;
  // authorization and the id are checked again after the dialog, and the
  // download lands in a sibling `.tmp` file that is renamed only when whole.
  let saveDialogOpen = false;
  ipcMain.handle(
    CHANNELS.saveSpaceFileAs,
    async (
      /** @type {IpcInvokeEvent} */ event,
      /** @type {unknown} */ fileId,
      /** @type {unknown} */ fileName,
    ) => {
      const key = ctx.keyOf(event.sender);
      if (key === null || !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)) {
        return { ok: false, error: "This page cannot save files from this Space." };
      }
      if (!isValidFileId(fileId)) {
        return { ok: false, error: "That file is not available." };
      }
      if (saveDialogOpen) {
        return { ok: false, error: "Another save is already in progress." };
      }
      saveDialogOpen = true;
      try {
        const options = { defaultPath: safeFileName(fileName) };
        const result = ctx.mainWindow
          ? await dialog.showSaveDialog(ctx.mainWindow, options)
          : await dialog.showSaveDialog(options);
        if (
          !result ||
          result.canceled ||
          typeof result.filePath !== "string" ||
          result.filePath === ""
        ) {
          return { ok: true, canceled: true };
        }
        // The dialog is a long await: the page may have switched Space or
        // navigated while it was open. Check the same sender again before a
        // byte crosses.
        if (
          !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key) ||
          !isValidFileId(fileId)
        ) {
          return { ok: false, error: "This page can no longer save that file." };
        }
        const target = result.filePath;
        const temporary = path.join(
          path.dirname(target),
          `.neha-${randomBytes(8).toString("hex")}.tmp`,
        );
        try {
          const downloaded = await downloadSpaceFile(
            /** @type {IpcInvokeEvent} */ event,
            key,
            fileId,
          );
          await writeDownload(downloaded.response, temporary, downloaded.signal);
          // The download can take a while: re-check the same sender again before
          // the finished file replaces the chosen target.
          if (
            ctx.keyOf(event.sender) !== key ||
            !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)
          ) {
            try {
              fs.rmSync(temporary, { force: true });
            } catch {}
            return { ok: false, error: "This page can no longer save that file." };
          }
          fs.renameSync(temporary, target);
        } catch (error) {
          try {
            fs.rmSync(temporary, { force: true });
          } catch {}
          ctx.log("a Space File could not be saved:", messageOf(error));
          return { ok: false, error: "That file could not be saved." };
        }
        return { ok: true };
      } catch (error) {
        ctx.log("the Save As dialog could not open:", messageOf(error));
        return { ok: false, error: "That file could not be saved." };
      } finally {
        saveDialogOpen = false;
      }
    },
  );

  // Exports this Space as a verified archive written where the User chooses.
  // One dialog and download at a time; the archive lands in a sibling `.tmp`
  // file and is renamed only when complete, so a failed or cancelled export
  // leaves no half-written file behind.
  let exportDialogOpen = false;
  ipcMain.handle(
    CHANNELS.saveSpaceExportAs,
    async (/** @type {IpcInvokeEvent} */ event, /** @type {unknown} */ fileName) => {
      const key = ctx.keyOf(event.sender);
      if (key === null || !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)) {
        return { ok: false, error: "This page cannot export data from this Space." };
      }
      if (exportDialogOpen) {
        return { ok: false, error: "Another export is already in progress." };
      }
      exportDialogOpen = true;
      try {
        const options = {
          defaultPath: spaceExportFileName(fileName),
          filters: [{ name: "Neha Space export", extensions: ["tar.gz"] }],
        };
        const result = ctx.mainWindow
          ? await dialog.showSaveDialog(ctx.mainWindow, options)
          : await dialog.showSaveDialog(options);
        if (
          !result ||
          result.canceled ||
          typeof result.filePath !== "string" ||
          result.filePath === ""
        ) {
          return { ok: true, canceled: true };
        }
        // The dialog is a long await: the page may have switched Space or
        // navigated while it was open. Check the same sender again before a
        // byte crosses.
        if (!mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)) {
          return { ok: false, error: "This page can no longer export this Space." };
        }
        const target = result.filePath;
        const temporary = path.join(
          path.dirname(target),
          `.neha-${randomBytes(8).toString("hex")}.tmp`,
        );
        try {
          const downloaded = await downloadSpaceExport(/** @type {IpcInvokeEvent} */ event, key);
          await writeDownload(
            downloaded.response,
            temporary,
            downloaded.signal,
            MAX_SPACE_EXPORT_BYTES,
          );
          // The download can take a while: re-check the same sender again
          // before the finished archive replaces the chosen target.
          if (
            ctx.keyOf(event.sender) !== key ||
            !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)
          ) {
            try {
              fs.rmSync(temporary, { force: true });
            } catch {}
            return { ok: false, error: "This page can no longer export this Space." };
          }
          fs.renameSync(temporary, target);
        } catch (error) {
          try {
            fs.rmSync(temporary, { force: true });
          } catch {}
          ctx.log("the Space data could not be exported:", messageOf(error));
          return { ok: false, error: "The Space data could not be exported." };
        }
        return { ok: true, path: target };
      } catch (error) {
        ctx.log("the export save dialog could not open:", messageOf(error));
        return { ok: false, error: "The Space data could not be exported." };
      } finally {
        exportDialogOpen = false;
      }
    },
  );

  // Exports one Chat or readable Group as Markdown through a native save
  // dialog. Writes to a sibling `.tmp` file and renames only on completion.
  let chatExportDialogOpen = false;
  ipcMain.handle(
    CHANNELS.saveChatExportAs,
    async (
      /** @type {IpcInvokeEvent} */ event,
      /** @type {unknown} */ chatId,
      /** @type {unknown} */ fileName,
    ) => {
      const key = ctx.keyOf(event.sender);
      if (key === null || !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)) {
        return { ok: false, error: "This page cannot export conversations from this Space." };
      }
      if (!isValidFileId(chatId)) {
        return { ok: false, error: "That conversation is not available." };
      }
      if (chatExportDialogOpen) {
        return { ok: false, error: "Another conversation export is already in progress." };
      }
      chatExportDialogOpen = true;
      try {
        const options = {
          defaultPath: chatExportFileName(fileName),
          filters: [{ name: "Markdown", extensions: ["md"] }],
        };
        const result = ctx.mainWindow
          ? await dialog.showSaveDialog(ctx.mainWindow, options)
          : await dialog.showSaveDialog(options);
        if (
          !result ||
          result.canceled ||
          typeof result.filePath !== "string" ||
          result.filePath === ""
        ) {
          return { ok: true, canceled: true };
        }
        if (!mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)) {
          return { ok: false, error: "This page can no longer export from this Space." };
        }
        const target = result.filePath;
        const temporary = path.join(
          path.dirname(target),
          `.neha-${randomBytes(8).toString("hex")}.tmp`,
        );
        try {
          const downloaded = await downloadChatExport(
            /** @type {IpcInvokeEvent} */ event,
            key,
            chatId,
          );
          await writeDownload(
            downloaded.response,
            temporary,
            downloaded.signal,
            MAX_DOWNLOAD_BYTES,
          );
          if (
            ctx.keyOf(event.sender) !== key ||
            !mayUseSpaceFilesNow(/** @type {IpcInvokeEvent} */ event, key)
          ) {
            try {
              fs.rmSync(temporary, { force: true });
            } catch {}
            return { ok: false, error: "This page can no longer export from this Space." };
          }
          fs.renameSync(temporary, target);
        } catch (error) {
          try {
            fs.rmSync(temporary, { force: true });
          } catch {}
          ctx.log("the conversation could not be exported:", messageOf(error));
          return { ok: false, error: "That conversation could not be exported." };
        }
        return { ok: true, path: target };
      } catch (error) {
        ctx.log("the conversation export save dialog could not open:", messageOf(error));
        return { ok: false, error: "That conversation could not be exported." };
      } finally {
        chatExportDialogOpen = false;
      }
    },
  );
}

module.exports = { registerWorkspaceFilesIpc };
