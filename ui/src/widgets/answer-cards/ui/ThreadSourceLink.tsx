import { t } from "@/shared/i18n";
import { escapeControls } from "@/shared/lib/format";
import Icon from "@/shared/ui/Icon";

// The optional Thread attribution a card shows when it is rendered outside
// its Thread: a quiet single-line button that opens the source Thread and
// focuses the card. The card's own caller resolves the title and destination.
export interface ApprovalThreadSource {
  title: string | null;
  onOpen: () => void;
}

export default function ThreadSourceLink(props: { source: ApprovalThreadSource }) {
  const title = () => {
    const value = props.source.title?.trim();
    return value ? escapeControls(value) : null;
  };
  const text = () => {
    const known = title();
    return known ? t("approval.thread", { title: known }) : t("approval.threadFallback");
  };
  return (
    <button
      type="button"
      class="approval__thread-link"
      aria-label={t("approval.threadOpenAria", {
        title: title() ?? t("approval.threadFallback"),
      })}
      onClick={() => props.source.onOpen()}
    >
      <Icon name="message" size="xs" class="approval__thread-link-icon" />
      <span class="approval__thread-link-text">{text()}</span>
      <Icon name="chevron-right" size="xs" class="approval__thread-link-chevron" />
    </button>
  );
}
