//! The Rule and Memory slice of the fake Space: state, reset, and commands.

import type { CommandResultMap, MemoryEntry, MemoryKind, MemoryScope, Rule } from "@/shared/api";
import type { FakeContext } from "./context";
import { MEMORY_LIMITS } from "./fixtures";
import type { FakeSpace } from "./state";

export function rulesState() {
  return {
    // The rules each Bot holds, like rule_list answers.
    rules: [] as Rule[],
    // The memory each Bot holds, by Bot, like memory_list answers. The command's
    // rows name no Bot, so the fake keeps the entries under the Bot they belong
    // to. A test sets them directly; a removal takes one away.
    memories: {} as Record<string, MemoryEntry[]>,
    // The room each kind of memory one Bot has, like memory_list answers.
    memoryLimits: { ...MEMORY_LIMITS } as Record<MemoryKind, number>,
    // The rules the Space was asked to add and to remove.
    ruleAdds: [] as unknown[],
    ruleRemoves: [] as string[],
    // The memory removals the Space was asked for, in order: the Bot the entry
    // must belong to, and the entry.
    memoryRemoves: [] as { bot: string; memory: string }[],
    // The memory saves the Space was asked for, with the whole payload, so a test
    // reads which scope the client wrote and which entry it replaced.
    memorySaves: [] as {
      bot: string;
      kind: MemoryKind;
      scope: MemoryScope;
      scope_id?: string | null;
      text: string;
      replaces?: string;
    }[],
    // The memory reads the Space is holding, oldest first. A test lets one answer
    // with `releaseMemoryRead`, so two reads can land out of the order they were
    // asked for.
    memoryHolds: [] as { release: () => void }[],
  };
}

export function resetRules(space: FakeSpace): void {
  space.rules = [];
  space.memories = {};
  space.memoryLimits = { ...MEMORY_LIMITS };
  space.ruleAdds = [];
  space.ruleRemoves = [];
  space.memorySaves = [];
  space.memoryRemoves = [];
}

export function rulesCommand(ctx: FakeContext, name: string, args: unknown): unknown {
  const { space, account, emit } = ctx;
  switch (name) {
    case "rule_add": {
      const asked = args as Record<string, unknown> & {
        bot: string;
        effect: Rule["effect"];
        tool: string;
      };
      space.ruleAdds.push(asked);
      const rule: Rule = {
        rule: `rule${space.rules.length + 1}`,
        bot: asked.bot,
        user: "u1",
        // The rule's cursor is the event's cursor, which `emit` writes next.
        seq: String(space.seq + 1),
        effect: asked.effect,
        tool: asked.tool,
        command_prefix: (asked.command_prefix as string | null) ?? null,
        path_prefix: (asked.path_prefix as string | null) ?? null,
        screen: false,
      };
      space.rules = [...space.rules, rule];
      emit("neha.rule.added", { rule: rule.rule, bot: rule.bot });
      return {
        rule: rule.rule,
        bot: rule.bot,
        user: rule.user ?? account.id,
        effect: rule.effect,
        tool: rule.tool ?? null,
        command_prefix: rule.command_prefix ?? null,
        path_prefix: rule.path_prefix ?? null,
        skill: rule.skill ?? null,
        skill_name: rule.skill_name ?? null,
        script: rule.script ?? null,
        server: rule.server ?? null,
        server_name: rule.server_name ?? null,
      } satisfies CommandResultMap["rule_add"];
    }
    case "rule_remove": {
      const asked = args as { rule: string };
      space.ruleRemoves.push(asked.rule);
      space.rules = space.rules.filter((known) => known.rule !== asked.rule);
      emit("neha.rule.removed", { rule: asked.rule });
      return { rule: asked.rule, user: account.id } satisfies CommandResultMap["rule_remove"];
    }
    case "memory_save": {
      const asked = args as {
        bot: string;
        kind: MemoryKind;
        scope: MemoryScope;
        scope_id?: string | null;
        text: string;
        replaces?: string;
      };
      space.memorySaves.push(asked);
      // One write replaces the entries it names and records the new one, the
      // way the Space's MemoryAdded event holds both in one step.
      const replaced = new Set(asked.replaces ? [asked.replaces] : []);
      const kept = (space.memories[asked.bot] ?? []).filter((entry) => !replaced.has(entry.memory));
      const memory = `mem${space.seq + 1}`;
      const entry: MemoryEntry = {
        memory,
        kind: asked.kind,
        scope: asked.scope,
        scope_id: asked.scope_id ?? null,
        author: account.id,
        author_bot: false,
        source: "c1",
        source_kind: "command",
        size: new TextEncoder().encode(asked.text).length,
        readable: true,
        removable: true,
        text: asked.text,
      };
      space.memories[asked.bot] = [...kept, entry];
      // The Space writes the entry to the record, so the page hears about its
      // own answer the way it hears about another client's.
      emit("neha.memory.added", { memory, bot: asked.bot });
      const remaining: Record<MemoryKind, number> = { ...space.memoryLimits };
      for (const known of space.memories[asked.bot] ?? []) remaining[known.kind] -= known.size;
      return {
        memory,
        kind: asked.kind,
        scope: asked.scope,
        scope_id: asked.scope_id ?? null,
        replaced: [...replaced],
        remaining,
        user: account.id,
      } satisfies CommandResultMap["memory_save"];
    }
    case "memory_remove": {
      const asked = args as { bot: string; memory: string };
      // The Space refuses an entry that belongs to another Bot, and names the
      // Bot the removal must fall under.
      const entries = space.memories[asked.bot] ?? [];
      if (!entries.some((entry) => entry.memory === asked.memory)) {
        throw new Error("no such memory entry");
      }
      space.memoryRemoves.push(asked);
      space.memories[asked.bot] = entries.filter((entry) => entry.memory !== asked.memory);
      // The Space writes the removal to the record, so the page hears about
      // its own answer the way it hears about another client's.
      emit("neha.memory.removed", { memory: asked.memory });
      return { memory: asked.memory, user: "u1" } satisfies CommandResultMap["memory_remove"];
    }
  }
  throw new Error(`the fake Space cannot answer ${name}`);
}
