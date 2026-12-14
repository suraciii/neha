// The invalidation epochs one Chat page shares. A read or write captures the
// epoch it started under, and an answer that lands after the page moved on is
// dropped instead of written. The signed-in session, the followed Run, and
// navigation moves are separate epochs: one of them changing must not make an
// answer about another one stale.
export interface RuntimeEpochs {
  run(): number;
  session(): number;
  navigation(): number;
  bumpRun(): void;
  bumpSession(): void;
  bumpNavigation(): void;
  isRun(captured: number): boolean;
  isSession(captured: number): boolean;
  isNavigation(captured: number): boolean;
}

export function createRuntimeEpochs(): RuntimeEpochs {
  let run = 0;
  let session = 0;
  let navigation = 0;
  return {
    run: () => run,
    session: () => session,
    navigation: () => navigation,
    bumpRun: () => {
      run += 1;
    },
    bumpSession: () => {
      session += 1;
    },
    bumpNavigation: () => {
      navigation += 1;
    },
    isRun: (captured) => captured === run,
    isSession: (captured) => captured === session,
    isNavigation: (captured) => captured === navigation,
  };
}
