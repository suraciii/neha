// The fake Space's command-shape check and refusal error.

// The client's own decoder rule shapes every frame, and the fake checks with it
// so a wrong-shaped call site fails here instead of passing only against the
// fake. The rule is imported through a promise started here rather than by a
// static import awaited at module load: the UI tests replace the client's
// `Commands` with the fake, and waiting for that mock while it is being created
// would close a module cycle between the fake and the mock.
type CommandShape = (name: string, args?: unknown) => unknown;

let commandShape: CommandShape | null = null;
// The fake refuses a command with the client's own ProtocolError, so the page
// reads it the way it reads the Space's refusal. The class arrives through the
// same promise as the decoder rule: a static import would close a module cycle
// between the fake and the mock that replaces it.
let protocolError: typeof import("@/shared/api").ProtocolError | null = null;
const commandShapeReady: Promise<CommandShape> = import("@/shared/api")
  .then((ws) => {
    commandShape = ws.commandPayload;
    protocolError = ws.ProtocolError;
    return ws.commandPayload;
  })
  .catch(() => {
    // A test can finish before this import lands; the worker then closes and the
    // import rejects. Commands skip the shape check rather than failing late.
    const noShapeCheck: CommandShape = () => {};
    return noShapeCheck;
  });

// One refusal the client reads as the Space's, in the error class the client
// knows. The class has loaded before any command runs.
export function refuseCommand(code: string, message: string): Error {
  const ErrorClass = protocolError;
  return ErrorClass ? new ErrorClass(code, message) : new Error(message);
}

// Nothing is returned once the rule has loaded, so a command checks its shape
// without yielding, the way the Space's decoder does.
export function checkCommandShape(name: string, args: unknown): void | Promise<void> {
  if (commandShape) {
    commandShape(name, args);
    return;
  }
  return commandShapeReady.then((shape) => {
    shape(name, args);
  });
}
