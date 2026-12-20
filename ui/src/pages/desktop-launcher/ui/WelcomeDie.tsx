import { createSignal } from "solid-js";
import { t } from "@/shared/i18n";
import { useReducedMotion } from "@/shared/lib/interaction";

const ROLL_SRC = "/icons/welcome-roll.webp";
const REST_SRC = "/icons/welcome-rest.png";

// This die belongs to the welcome page. Its rolls never change a Bot's picture.
export default function WelcomeDie(props: { active: boolean }) {
  const reduced = useReducedMotion();
  const [rollCount, setRollCount] = createSignal(0);
  const [motionFailed, setMotionFailed] = createSignal(false);
  const interactive = () => props.active && !reduced() && !motionFailed();
  const src = () => (interactive() ? `${ROLL_SRC}?r=${rollCount()}` : REST_SRC);
  const label = () => t("bots.new.roll");

  return (
    <button
      type="button"
      class="launcher__die"
      disabled={!interactive()}
      aria-hidden={!interactive() ? "true" : undefined}
      aria-label={interactive() ? label() : undefined}
      title={interactive() ? label() : undefined}
      onClick={() => {
        if (interactive()) setRollCount((value) => value + 1);
      }}
    >
      <img
        src={src()}
        alt=""
        width="360"
        height="360"
        decoding="async"
        onError={() => {
          if (interactive()) setMotionFailed(true);
        }}
      />
    </button>
  );
}
