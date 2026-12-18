import type { Commands, PageView } from "@/shared/api";

// The public read-only link a Page carries once its owner enables it.
export type PagePublicLink = NonNullable<PageView["public_link"]>;

export function publicLinkOf(view: PageView | null): PagePublicLink | null {
  const link = view?.public_link;
  if (link === null || link === undefined || typeof link.url !== "string") return null;
  return link;
}

// The two commands that turn a Page's public link on and off. Their answer
// is the Page's write result, which carries no link: the Space keeps the
// link's address out of every stored answer, and only `page_show` names it
// to the owner.
export type PublicLinkCommand = (
  name: "page_public_link_enable" | "page_public_link_revoke",
  args: { page: string },
) => Promise<Pick<PageView, "id">>;

export function publicLinkCommand(commands: Commands): PublicLinkCommand {
  return (name, args) =>
    name === "page_public_link_enable"
      ? commands.command("page_public_link_enable", args)
      : commands.command("page_public_link_revoke", args);
}
