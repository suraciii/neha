// The invalidation epochs one Chat page shares. A read or write captures the
// epoch it started under, and an answer that lands after the page moved on is
// dropped instead of written. The signed-in session, the Chat's own run
// generation, and navigation moves are separate counters: one of them
// changing must not make an answer about another one stale. Following one
// particular Run has its own version in the runtime; this run epoch only marks
// the generation a Chat surface read belongs to.
export interface RuntimeEpochs {
  run(): number;
  session(): number;
  navigation(): number;
  bumpRun(): void;
  bumpSession(): void;
  bumpNavigation(): void;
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
  };
}
