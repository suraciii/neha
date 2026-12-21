import type { PackageView } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { displayPackageDescription } from "./text";

// A package's descriptive icons stay inside the existing icon set; the model
// names only the glyph it asks the detail page to draw.
export type FeatureIcon =
  | "search"
  | "edit"
  | "send"
  | "terminal"
  | "check"
  | "branch"
  | "message"
  | "grid"
  | "inbox"
  | "wrench"
  | "book"
  | "server"
  | "info";

export interface PackageFeature {
  icon: FeatureIcon;
  title: string;
  description: string;
}

interface FeatureCopy {
  icon: FeatureIcon;
  title: MessageKey;
  description: MessageKey;
}

// The official built-in packages are the packages whose capabilities Neha
// itself can state. The key is the stable package identifier, so the same
// package shows the same features before and after it is installed, and a new
// version may update its copy without changing the installed state.
const BUILT_IN_FEATURES: Record<string, readonly FeatureCopy[]> = {
  email: [
    {
      icon: "search",
      title: "plugins.features.email.search.title",
      description: "plugins.features.email.search.description",
    },
    {
      icon: "edit",
      title: "plugins.features.email.draft.title",
      description: "plugins.features.email.draft.description",
    },
    {
      icon: "send",
      title: "plugins.features.email.send.title",
      description: "plugins.features.email.send.description",
    },
  ],
  office: [
    {
      icon: "edit",
      title: "plugins.features.office.create.title",
      description: "plugins.features.office.create.description",
    },
    {
      icon: "wrench",
      title: "plugins.features.office.edit.title",
      description: "plugins.features.office.edit.description",
    },
    {
      icon: "check",
      title: "plugins.features.office.verify.title",
      description: "plugins.features.office.verify.description",
    },
  ],
  coding: [
    {
      icon: "terminal",
      title: "plugins.features.coding.setup.title",
      description: "plugins.features.coding.setup.description",
    },
    {
      icon: "edit",
      title: "plugins.features.coding.edit.title",
      description: "plugins.features.coding.edit.description",
    },
    {
      icon: "check",
      title: "plugins.features.coding.verify.title",
      description: "plugins.features.coding.verify.description",
    },
  ],
  github: [
    {
      icon: "search",
      title: "plugins.features.github.issues.title",
      description: "plugins.features.github.issues.description",
    },
    {
      icon: "check",
      title: "plugins.features.github.reviews.title",
      description: "plugins.features.github.reviews.description",
    },
    {
      icon: "grid",
      title: "plugins.features.github.digest.title",
      description: "plugins.features.github.digest.description",
    },
  ],
  drawio: [
    {
      icon: "branch",
      title: "plugins.features.drawio.diagram.title",
      description: "plugins.features.drawio.diagram.description",
    },
    {
      icon: "edit",
      title: "plugins.features.drawio.edit.title",
      description: "plugins.features.drawio.edit.description",
    },
  ],
  excalidraw: [
    {
      icon: "message",
      title: "plugins.features.excalidraw.sketch.title",
      description: "plugins.features.excalidraw.sketch.description",
    },
    {
      icon: "branch",
      title: "plugins.features.excalidraw.process.title",
      description: "plugins.features.excalidraw.process.description",
    },
  ],
  notion: [
    {
      icon: "search",
      title: "plugins.features.notion.find.title",
      description: "plugins.features.notion.find.description",
    },
    {
      icon: "edit",
      title: "plugins.features.notion.edit.title",
      description: "plugins.features.notion.edit.description",
    },
  ],
  linear: [
    {
      icon: "grid",
      title: "plugins.features.linear.plan.title",
      description: "plugins.features.linear.plan.description",
    },
    {
      icon: "check",
      title: "plugins.features.linear.track.title",
      description: "plugins.features.linear.track.description",
    },
  ],
  gmail: [
    {
      icon: "inbox",
      title: "plugins.features.gmail.inbox.title",
      description: "plugins.features.gmail.inbox.description",
    },
    {
      icon: "edit",
      title: "plugins.features.gmail.draft.title",
      description: "plugins.features.gmail.draft.description",
    },
  ],
  fastmail: [
    {
      icon: "inbox",
      title: "plugins.features.fastmail.inbox.title",
      description: "plugins.features.fastmail.inbox.description",
    },
    {
      icon: "edit",
      title: "plugins.features.fastmail.draft.title",
      description: "plugins.features.fastmail.draft.description",
    },
  ],
  sentry: [
    {
      icon: "search",
      title: "plugins.features.sentry.find.title",
      description: "plugins.features.sentry.find.description",
    },
    {
      icon: "wrench",
      title: "plugins.features.sentry.locate.title",
      description: "plugins.features.sentry.locate.description",
    },
  ],
  context7: [
    {
      icon: "book",
      title: "plugins.features.context7.docs.title",
      description: "plugins.features.context7.docs.description",
    },
    {
      icon: "terminal",
      title: "plugins.features.context7.examples.title",
      description: "plugins.features.context7.examples.description",
    },
  ],
};

const BUILT_IN_SOURCE = "builtin://official";

// What the package itself can state when no capability copy names it: its
// own Skills and MCP servers, or its own description. Nothing is inferred
// from a name alone.
function packageContentsFeatures(view: PackageView): PackageFeature[] {
  const features: PackageFeature[] = [];
  for (const skill of view.skills) {
    features.push({
      icon: "book",
      title: skill.name,
      description: skill.description,
    });
  }
  for (const server of view.servers) {
    features.push({
      icon: "server",
      title: server.name,
      description: server.url ?? server.command ?? "",
    });
  }
  if (features.length > 0) return features;
  const description = displayPackageDescription(view.name, view.description, view.source);
  return description === null
    ? []
    : [{ icon: "info", title: t("plugins.features.about"), description }];
}

// The features one open package states. The package's install state never
// takes part: a preview and the installed package show the same features.
export function featuresForPackage(view: PackageView): PackageFeature[] {
  if (view.source === BUILT_IN_SOURCE) {
    const known = BUILT_IN_FEATURES[view.name.toLowerCase()];
    if (known !== undefined) {
      return known.map((feature) => ({
        icon: feature.icon,
        title: t(feature.title),
        description: t(feature.description),
      }));
    }
  }
  return packageContentsFeatures(view);
}
