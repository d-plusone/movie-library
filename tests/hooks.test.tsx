import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useLayoutEffect, useRef } from "react";
import { describe, expect, it, vi } from "vitest";
import {
  useDebouncedValue,
  useFocusTrap,
  useVirtualRender,
} from "../src/renderer/src/lib/hooks";

describe("useDebouncedValue", () => {
  function Harness({ value }: { value: string }) {
    const debounced = useDebouncedValue(value, 200);
    return <span data-testid="value">{debounced}</span>;
  }

  it("updates only after the delay has elapsed", () => {
    vi.useFakeTimers();
    const { rerender } = render(<Harness value="a" />);
    expect(screen.getByTestId("value")).toHaveTextContent("a");

    rerender(<Harness value="b" />);
    expect(screen.getByTestId("value")).toHaveTextContent("a");

    act(() => {
      vi.advanceTimersByTime(199);
    });
    expect(screen.getByTestId("value")).toHaveTextContent("a");

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(screen.getByTestId("value")).toHaveTextContent("b");
  });
});

describe("useFocusTrap", () => {
  function TrapHarness({ active = true }: { active?: boolean }) {
    const ref = useRef<HTMLDivElement>(null);
    useFocusTrap(ref, active);
    return (
      <div ref={ref}>
        <button type="button">first</button>
        <button type="button">middle</button>
        <button type="button">last</button>
      </div>
    );
  }

  it("moves focus into the container and wraps Tab / Shift+Tab", () => {
    render(<TrapHarness />);
    const first = screen.getByRole("button", { name: "first" });
    const last = screen.getByRole("button", { name: "last" });
    expect(first).toHaveFocus();

    last.focus();
    fireEvent.keyDown(document, { key: "Tab" });
    expect(first).toHaveFocus();

    fireEvent.keyDown(document, { key: "Tab", shiftKey: true });
    expect(last).toHaveFocus();
  });

  it("does not move focus while inactive", () => {
    render(
      <>
        <button type="button">outside</button>
        <TrapHarness active={false} />
      </>,
    );
    const outside = screen.getByRole("button", { name: "outside" });
    outside.focus();
    expect(outside).toHaveFocus();
  });

  it("traps focus when the dialog content mounts later", () => {
    function LateMount({ ready }: { ready: boolean }) {
      const ref = useRef<HTMLDivElement>(null);
      useFocusTrap(ref, true);
      return ready ? (
        <div ref={ref}>
          <button type="button">late</button>
        </div>
      ) : (
        <span>loading</span>
      );
    }
    const { rerender } = render(<LateMount ready={false} />);
    rerender(<LateMount ready={true} />);
    expect(screen.getByRole("button", { name: "late" })).toHaveFocus();
  });
});

describe("useVirtualRender", () => {
  interface Item {
    id: number;
  }
  const items: Item[] = Array.from({ length: 100 }, (_, index) => ({ id: index + 1 }));

  function Harness() {
    const containerRef = useRef<HTMLDivElement>(null);
    useLayoutEffect(() => {
      const el = containerRef.current;
      if (el === null) return;
      Object.defineProperty(el, "clientHeight", { configurable: true, value: 600 });
      Object.defineProperty(el, "clientWidth", { configurable: true, value: 900 });
      Object.defineProperty(el, "scrollTop", {
        configurable: true,
        writable: true,
        value: 0,
      });
    }, []);
    const { startIndex, endIndex, topSpacer, bottomSpacer, revealIndex } =
      useVirtualRender(items, "grid", 3, containerRef);
    return (
      <div ref={containerRef} id="videoList">
        <button type="button" onClick={() => revealIndex(50)}>
          reveal 50
        </button>
        <span data-testid="range">{`${startIndex}-${endIndex}`}</span>
        <span data-testid="spacers">{`${topSpacer}/${bottomSpacer}`}</span>
      </div>
    );
  }

  function mockComputedStyle(): void {
    const original = window.getComputedStyle.bind(window);
    vi.spyOn(window, "getComputedStyle").mockImplementation((element) => {
      if ((element as HTMLElement).id === "videoList") {
        return {
          rowGap: "24px",
          paddingTop: "24px",
          paddingBottom: "24px",
        } as CSSStyleDeclaration;
      }
      return original(element);
    });
  }

  it("renders only visible rows plus overscan and smoothly updates the window on revealIndex", async () => {
    mockComputedStyle();
    render(<Harness />);

    // viewport 600px / 行送り 344px -> 可視 2 行 + 前後 2 行 = 4 行 × 3 列
    expect(screen.getByTestId("range")).toHaveTextContent("0-12");
    // (34 行 - 4 行) * 344 - 24 = 10296
    expect(screen.getByTestId("spacers")).toHaveTextContent("0/10296");

    fireEvent.click(screen.getByRole("button", { name: "reveal 50" }));
    const list = document.getElementById("videoList")!;
    expect(vi.mocked(list.scrollTo)).toHaveBeenCalledWith(
      expect.objectContaining({ behavior: "smooth" }),
    );
    await waitFor(() => {
      const [start, end] = screen
        .getByTestId("range")
        .textContent!.split("-")
        .map(Number);
      expect(start).toBeLessThanOrEqual(50);
      expect(end).toBeGreaterThan(50);
    });
    expect(screen.getByTestId("spacers").textContent).not.toBe("0/10296");
  });
});
