import { createSignal, Show } from "solid-js";
import type { ScreenIntent } from "@/shared/api";
import { t } from "@/shared/i18n";
import IconButton from "@/shared/ui/IconButton";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import type { TouchMode } from "../model/trackpad";
import {
  CURSOR_HOTSPOT_X,
  CURSOR_HOTSPOT_Y,
  intentLabel,
  LONG_PRESS_CIRCUMFERENCE,
  LONG_PRESS_RADIUS,
} from "./screenSupport";

function EdgeScrollButton(props: {
  label: string;
  onPointerDown: (event: PointerEvent) => void;
  onPointerMove: (event: PointerEvent) => void;
  onPointerUp: (event: PointerEvent) => void;
  onPointerCancel: (event: PointerEvent) => void;
  onKeyDown: (event: KeyboardEvent) => void;
}) {
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const tip = useTooltip({
    content: () => props.label,
    anchor,
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <>
      <button
        ref={setAnchor}
        class="screen__edge-scroll"
        type="button"
        aria-label={props.label}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={(event) => {
          tip.onPointerDown();
          props.onPointerDown(event);
        }}
        onPointerMove={props.onPointerMove}
        onPointerUp={props.onPointerUp}
        onPointerCancel={props.onPointerCancel}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onKeyDown={props.onKeyDown}
      />
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={props.label}
        onClose={tip.hide}
      />
    </>
  );
}

// The transient marks drawn over the picture: the virtual pointer, click
// ripples, the long-press ring, the Bot's gesture caption and point ring, the
// takeover notice, the direct-touch edge strip, and the collapsed landscape
// handle. Each follows the picture's transform through `overlayPoint`.
export default function ScreenOverlays(props: {
  overlayActive: boolean;
  touchMode: TouchMode;
  cursor: { x: number; y: number } | null;
  ripple: { kind: "left" | "right"; x: number; y: number; token: number } | null;
  longPress: { progress: number; x: number; y: number } | null;
  edgeScrollVisible: boolean;
  intent: ScreenIntent | null;
  intentRing: { x: number; y: number; token: number } | null;
  controlNotice: boolean;
  mobileTakeover: boolean;
  landscapeCollapsed: boolean;
  overlayPoint: (point: { x: number; y: number }) => string;
  onEdgeScrollDown: (event: PointerEvent) => void;
  onEdgeScrollMove: (event: PointerEvent) => void;
  onEdgeScrollEnd: (event: PointerEvent) => void;
  onEdgeScrollKeyDown: (event: KeyboardEvent) => void;
  onExpandChrome: () => void;
}) {
  return (
    <>
      <Show when={props.overlayActive}>
        <Show when={props.touchMode === "trackpad" ? props.cursor : null}>
          {(point) => (
            <svg
              class="screen__cursor"
              viewBox="0 0 24 24"
              aria-hidden="true"
              style={{
                transform: `${props.overlayPoint(point())} translate(-${CURSOR_HOTSPOT_X}px, -${CURSOR_HOTSPOT_Y}px)`,
              }}
            >
              <path
                d="M5.8 3.8 19 12.6l-5.9 1.1-3 5.9Z"
                fill="#ffffff"
                stroke="#000000"
                stroke-width="1.5"
                stroke-linejoin="round"
              />
            </svg>
          )}
        </Show>
        <Show when={props.ripple} keyed>
          {(spot) => (
            <span
              class="screen__ripple"
              aria-hidden="true"
              style={{ transform: props.overlayPoint(spot) }}
            >
              <span
                class={
                  spot.kind === "right"
                    ? "screen__ripple-ring screen__ripple-ring--right"
                    : "screen__ripple-ring"
                }
              />
            </span>
          )}
        </Show>
        <Show when={props.longPress}>
          {(press) => (
            <span
              class="screen__longpress"
              aria-hidden="true"
              style={{ transform: props.overlayPoint(press()) }}
            >
              <svg viewBox="0 0 44 44" aria-hidden="true">
                <circle class="screen__longpress-track" cx="22" cy="22" r={LONG_PRESS_RADIUS} />
                <circle
                  class="screen__longpress-bar"
                  cx="22"
                  cy="22"
                  r={LONG_PRESS_RADIUS}
                  stroke-dasharray={`${LONG_PRESS_CIRCUMFERENCE}`}
                  stroke-dashoffset={`${LONG_PRESS_CIRCUMFERENCE * (1 - Math.min(Math.max(press().progress, 0), 1))}`}
                />
              </svg>
            </span>
          )}
        </Show>
      </Show>
      <Show when={props.edgeScrollVisible}>
        {/* A 24px gesture strip, not a control: its pointer drags turn into
            wheel turns, so it stays a bare button with its own pointer keys. */}
        <EdgeScrollButton
          label={t("screen.edgeScroll")}
          onPointerDown={props.onEdgeScrollDown}
          onPointerMove={props.onEdgeScrollMove}
          onPointerUp={props.onEdgeScrollEnd}
          onPointerCancel={props.onEdgeScrollEnd}
          onKeyDown={props.onEdgeScrollKeyDown}
        />
      </Show>
      <Show when={props.intent}>
        {(intent) => (
          <div class="screen__intent" role="status">
            {intentLabel(intent().kind)}
          </div>
        )}
      </Show>
      <Show when={props.intentRing} keyed>
        {(spot) => (
          <span
            class="screen__intent-spot"
            aria-hidden="true"
            style={{ transform: props.overlayPoint(spot) }}
          >
            <span class="screen__intent-ring" />
          </span>
        )}
      </Show>
      <Show when={props.controlNotice}>
        <div class="screen__control-notice" role="status">
          {props.mobileTakeover ? t("screen.controlNoticeMobile") : t("screen.controlNotice")}
        </div>
      </Show>
      <Show when={props.landscapeCollapsed}>
        <IconButton
          icon="chevron-left"
          label={t("screen.chrome.show")}
          size="md"
          class="screen__handle"
          ariaExpanded={false}
          onClick={props.onExpandChrome}
        />
      </Show>
    </>
  );
}
