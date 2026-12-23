import { useEffect, useState } from "react";
import { CopyButton } from "./ui";

function bounds(selector: string) {
  const box = document.querySelector(selector)?.getBoundingClientRect();
  return box ? `${Math.round(box.top)} to ${Math.round(box.bottom)}` : "none";
}

function measure() {
  const app = document.querySelector(".app");
  const padding = app && getComputedStyle(app);
  const mode = ["fullscreen", "standalone", "minimal-ui", "browser"].find((name) => matchMedia(`(display-mode: ${name})`).matches);
  return [
    `innerHeight: ${window.innerHeight}`,
    `visualViewport height: ${window.visualViewport?.height ?? "none"}`,
    `screen: ${screen.width} x ${screen.height}`,
    `display-mode: ${mode ?? "unknown"}`,
    `.app top to bottom: ${bounds(".app")}`,
    `.stage top to bottom: ${bounds(".stage")}`,
    `.app padding-top: ${padding?.paddingTop ?? "none"}`,
    `.app padding-bottom: ${padding?.paddingBottom ?? "none"}`,
  ].join("\n");
}

function Measurements() {
  const [text, setText] = useState(measure);
  useEffect(() => {
    const update = () => setText(measure());
    window.addEventListener("resize", update);
    window.visualViewport?.addEventListener("resize", update);
    return () => {
      window.removeEventListener("resize", update);
      window.visualViewport?.removeEventListener("resize", update);
    };
  }, []);
  return <>
    <pre className="mono">{text}</pre>
    <CopyButton text={text} label="Copy the viewport readout" />
  </>;
}

/** The sizes behind a layout problem in the installed app, where a phone has no web inspector. */
export function ViewportReadout() {
  const [open, setOpen] = useState(false);
  return <details className="viewport-readout" onToggle={(event) => setOpen(event.currentTarget.open)}>
    <summary>Viewport readout</summary>
    {open && <Measurements />}
  </details>;
}
