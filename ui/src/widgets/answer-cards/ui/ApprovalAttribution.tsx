import { Match, Switch } from "solid-js";

import { t } from "@/shared/i18n";
import { escapeControls } from "@/shared/lib/format";
import Icon from "@/shared/ui/Icon";

export interface ApprovalAttributionFacts {
  review_reason?: string | null;
  review_failed?: boolean;
  review_unavailable?: boolean;
}

// Whether the card carries an Auto review attribution line of its own, rather
// than only the deterministic rule/boundary sentence.
export function hasReviewAttribution(approval: ApprovalAttributionFacts): boolean {
  const reason = approval.review_reason;
  return (
    approval.review_failed === true ||
    approval.review_unavailable === true ||
    (typeof reason === "string" && reason.trim() !== "")
  );
}

// One attribution for the active card and its settled record: reviewer pause
// with the model's sentence, timeout/error fallback, or no usable model.
export default function ApprovalAttribution(props: { approval: ApprovalAttributionFacts }) {
  const reviewReason = () => {
    const said = props.approval.review_reason;
    return typeof said === "string" && said.trim() !== "" ? said : null;
  };
  return (
    <Switch>
      <Match when={props.approval.review_failed === true}>
        <p class="approval__reason approval__review-status approval__review-failed" role="status">
          <Icon name="clock" size="sm" />
          <span>{t("chat.approval.reviewFailed")}</span>
        </p>
      </Match>
      <Match when={props.approval.review_unavailable === true}>
        <p class="approval__reason approval__review-status approval__unavailable" role="status">
          <Icon name="info" size="sm" />
          <span>{t("chat.approval.reviewUnavailable")}</span>
        </p>
      </Match>
      <Match when={reviewReason() !== null}>
        <div class="approval__reason approval__review-paused">
          <p class="approval__review-label">
            <Icon name="shield" size="sm" />
            <span>{t("chat.approval.reviewPaused")}</span>
          </p>
          <blockquote>{escapeControls(reviewReason() ?? "")}</blockquote>
        </div>
      </Match>
    </Switch>
  );
}
