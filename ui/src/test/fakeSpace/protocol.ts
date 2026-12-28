// The fake Space's command-shape check and refusal error.

import { ProtocolError } from "@/shared/lib/errors";

// The client's own decoder rule shapes every frame, and the fake checks with it
// so a wrong-shaped call site fails here instead of passing only against the
// fake. The concrete rule module is imported instead of the `@/shared/api`
// barrel: the UI tests replace that barrel's `Commands` with the fake, and
// importing it here would close a module cycle between the fake and the mock.
type CommandShape = (name: string, args?: unknown) => unknown;

let commandShape: CommandShape | null = null;
const commandShapeReady: Promise<CommandShape> = import("@/shared/api/ws/ws")
  .then((ws) => {
    commandShape = ws.commandPayload;
    return ws.commandPayload;
  })
  .catch(() => {
    // A test can finish before this import lands; the worker then closes and
    // the import rejects. Commands skip the shape check rather than failing
    // late.
    const noShapeCheck: CommandShape = () => {};
    return noShapeCheck;
  });

// One refusal the client reads as the Space's, in the error class the client
// knows. The class has loaded before any command runs.
export function refuseCommand(code: string, message: string): Error {
  return new ProtocolError(code, message);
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
