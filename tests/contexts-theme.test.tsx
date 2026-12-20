import { act, render } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ThemeProvider, useTheme } from "../src/renderer/src/state/ThemeContext";

function mockMatchMedia(matches: boolean): {
  setMatches: (next: boolean) => void;
  notifyChange: () => void;
} {
  let current = matches;
  const listeners = new Set<() => void>();
  const mql = {
    get matches() {
      return current;
    },
    media: "(prefers-color-scheme: dark)",
    onchange: null,
    addEventListener: (_type: string, listener: () => void) => {
      listeners.add(listener);
    },
    removeEventListener: (_type: string, listener: () => void) => {
      listeners.delete(listener);
    },
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  };
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: vi.fn(() => mql as unknown as MediaQueryList),
  });
  return {
    setMatches: (next) => {
      current = next;
    },
    notifyChange: () => {
      for (const listener of [...listeners]) listener();
    },
  };
}

function Harness() {
  const { theme, toggleTheme, setTheme } = useTheme();
  return (
    <div>
      <span data-testid="theme">{theme}</span>
      <button type="button" onClick={toggleTheme}>
        toggle
      </button>
      <button type="button" onClick={() => setTheme("system")}>
        system
      </button>
    </div>
  );
}

describe("ThemeContext", () => {
  it("defaults to dark and persists toggles", () => {
    mockMatchMedia(false);
    const { getByTestId, getByRole } = render(
      <ThemeProvider>
        <Harness />
      </ThemeProvider>,
    );
    expect(getByTestId("theme")).toHaveTextContent("dark");
    expect(document.body).toHaveAttribute("data-theme", "dark");

    act(() => {
      getByRole("button", { name: "toggle" }).click();
    });
    expect(getByTestId("theme")).toHaveTextContent("light");
    expect(localStorage.getItem("theme")).toBe("light");
    expect(document.body).toHaveAttribute("data-theme", "light");
  });

  it("toggles from system theme based on the resolved appearance", () => {
    localStorage.setItem("theme", "system");
    mockMatchMedia(true);
    const { getByTestId, getByRole } = render(
      <ThemeProvider>
        <Harness />
      </ThemeProvider>,
    );
    expect(getByTestId("theme")).toHaveTextContent("system");
    expect(document.body).toHaveAttribute("data-theme", "dark");

    act(() => {
      getByRole("button", { name: "toggle" }).click();
    });
    // system(暗) からトグルしたら明るいテーマへ切り替わる
    expect(getByTestId("theme")).toHaveTextContent("light");
    expect(document.body).toHaveAttribute("data-theme", "light");
  });

  it("follows OS theme changes while set to system", () => {
    localStorage.setItem("theme", "system");
    const media = mockMatchMedia(true);
    const { getByRole } = render(
      <ThemeProvider>
        <Harness />
      </ThemeProvider>,
    );
    expect(document.body).toHaveAttribute("data-theme", "dark");

    act(() => {
      media.setMatches(false);
      media.notifyChange();
    });
    expect(document.body).toHaveAttribute("data-theme", "light");

    act(() => {
      getByRole("button", { name: "system" }).click();
    });
    expect(document.body).toHaveAttribute("data-theme", "light");
  });
});
