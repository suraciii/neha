import type { Message } from "@/shared/api";

// A Message's Files in their recorded order. The multi-file projection wins
// when the Space sends it; records written before `files` existed keep their
// original single File.
export function messageFiles(message: Message): string[] {
  if (Array.isArray(message.files) && message.files.length > 0) return message.files;
  return message.file ? [message.file] : [];
}
