import "./Meter.css";

export interface MeterProps {
  /** Used or completed amount. The fill always grows from the start by value / max. */
  value: number;
  /** The whole the value is measured against. */
  max: number;
  /** Names what the bar measures for a reader. */
  label: string;
  tone?: "accent" | "warning" | "danger" | "success";
  /** A zero whole has no arithmetic fraction. "full" keeps the legacy
   * exhausted reading of a zero limit or a zero grant; the default is empty. */
  zeroMax?: "empty" | "full";
  /** Optional spoken reading, such as "3 of 5 GB used". */
  valueText?: string;
  class?: string;
}

// One linear usage meter: a 4px track whose fill is the used fraction of max.
// It reports progressbar semantics for assistive technology and never reverses
// the direction: a larger value always fills further toward the end.
export default function Meter(props: MeterProps) {
  const whole = () => (Number.isFinite(props.max) && props.max > 0 ? props.max : 0);
  const amount = () => {
    const current = Number.isFinite(props.value) ? props.value : 0;
    if (whole() === 0) return 0;
    return Math.min(Math.max(current, 0), whole());
  };
  const percent = () => (whole() === 0 ? 0 : (amount() / whole()) * 100);
  const zeroFull = () => whole() === 0 && props.zeroMax === "full";
  const fillPercent = () => (whole() === 0 ? (zeroFull() ? 100 : 0) : percent());
  // A progressbar with max=0 is an invalid range; a zero whole reads as 0..100
  // so a zero limit or grant still reports a meaningful, valid reading.
  const ariaMax = () => (whole() === 0 ? 100 : whole());
  const ariaNow = () => (whole() === 0 ? (zeroFull() ? 100 : 0) : amount());
  const tone = () => props.tone ?? "accent";

  return (
    <div
      class={["meter", tone() === "accent" ? "" : `meter--${tone()}`, props.class ?? ""]
        .filter(Boolean)
        .join(" ")}
      role="progressbar"
      aria-label={props.label}
      aria-valuemin={0}
      aria-valuemax={ariaMax()}
      aria-valuenow={ariaNow()}
      aria-valuetext={props.valueText}
    >
      <div class="meter__fill" style={{ width: `${fillPercent()}%` }} />
    </div>
  );
}
