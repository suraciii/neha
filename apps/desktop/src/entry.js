// Electron owns require.main. Keep startup separate from the importable shell.
require("./main").createDesktopShell().start();
