// Moving and zooming what a canvas shows.
import { type Signal, useSignal } from "@preact/signals";
import type { ComponentChildren, RefObject } from "preact";
import { useLayoutEffect, useRef } from "preact/hooks";
import type { View } from "./fit.ts";
import { Sign } from "./sign.tsx";

export interface Size {
  width: number;
  height: number;
}

/** The drawing on the page, with its size in pixels. */
export function useSheet(): { box: RefObject<SVGSVGElement | null>; size: Signal<Size> } {
  const box = useRef<SVGSVGElement>(null);
  const size = useSignal({ width: 900, height: 420 });
  useLayoutEffect(() => {
    const element = box.current;
    if (!element) return;
    const observer = new ResizeObserver(() => {
      size.value = { width: element.clientWidth, height: element.clientHeight };
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [size]);
  return { box, size };
}

/** What is in sight: `fitting`, until somebody moves or zooms it. With `isPart`, the wheel alone scrolls the page. */
export function useView(box: RefObject<SVGSVGElement | null>, { width, height }: Size, fitting: View, isPart = false) {
  /** Undefined shows everything, whatever the size of the window. */
  const chosen = useSignal<View | undefined>(undefined);
  const view = chosen.value ?? fitting;
  const zoom = (by: number, x = width / 2, y = height / 2) => {
    const now = chosen.value ?? view;
    const next = Math.min(Math.max(now.zoom * by, 0.2), 4);
    const share = next / now.zoom;
    chosen.value = { x: x - (x - now.x) * share, y: y - (y - now.y) * share, zoom: next };
  };
  const pan = (x: number, y: number) => {
    const now = chosen.value ?? view;
    chosen.value = { ...now, x: now.x + x, y: now.y + y };
  };
  const wheel = useRef((_event: WheelEvent) => {});
  wheel.current = (event) => {
    if (isPart && !event.ctrlKey && !event.metaKey) return;
    event.preventDefault();
    const { left, top } = (event.currentTarget as Element).getBoundingClientRect();
    const lines = event.deltaMode === 0 ? event.deltaY : event.deltaY * 30;
    zoom(Math.exp(-Math.min(Math.max(lines, -100), 100) / 400), event.clientX - left, event.clientY - top);
  };
  useLayoutEffect(() => {
    const element = box.current;
    const listen = (event: WheelEvent) => wheel.current(event);
    // Preact adds passive listeners, which cannot keep the page from scrolling.
    element?.addEventListener("wheel", listen, { passive: false });
    // Two fingers are for the network, also where one scrolls the page.
    const keep = (event: TouchEvent) => {
      if (event.touches.length > 1 && event.cancelable) event.preventDefault();
    };
    element?.addEventListener("touchmove", keep, { passive: false });
    return () => {
      element?.removeEventListener("wheel", listen);
      element?.removeEventListener("touchmove", keep);
    };
  }, []);
  /** Keeps what is in sight, also when something is moved and other things would fit. */
  const hold = () => {
    chosen.value = view;
  };
  const showAll = () => {
    chosen.value = undefined;
  };
  return { view, zoom, pan, hold, showAll };
}

/** The buttons in the corner. */
export function Tools(props: { isAside?: boolean; zoom: (by: number) => void; children: ComponentChildren }) {
  const { isAside = false, zoom, children } = props;
  return (
    <div class={isAside ? "tools aside" : "tools"}>
      <button type="button" aria-label="Zoom in" title="Zoom in" onClick={() => zoom(1.25)}>
        <Sign d="M8 3V13M3 8H13" />
      </button>
      <button type="button" aria-label="Zoom out" title="Zoom out" onClick={() => zoom(0.8)}>
        <Sign d="M3 8H13" />
      </button>
      {children}
    </div>
  );
}
