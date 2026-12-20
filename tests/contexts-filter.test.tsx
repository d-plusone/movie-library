import { act, fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import {
  FilterProvider,
  useFilters,
} from "../src/renderer/src/state/FilterContext";

let api: ReturnType<typeof useFilters>;

function Harness() {
  api = useFilters();
  return (
    <div>
      <span data-testid="dirs">{api.filters.directories.join(",")}</span>
      <span data-testid="save-enabled">{String(api.saveEnabled)}</span>
      <button type="button" onClick={api.deselectAllDirectories}>
        deselect all
      </button>
    </div>
  );
}

function renderFilter() {
  return render(
    <FilterProvider>
      <Harness />
    </FilterProvider>,
  );
}

function storedSelectedDirectories(): string[] | null {
  const raw = localStorage.getItem("filterState");
  if (raw === null) return null;
  const parsed = JSON.parse(raw) as { selectedDirectories?: string[] };
  return parsed.selectedDirectories ?? null;
}

describe("FilterContext directory sync", () => {
  it("does not persist empty state before directories are synced (first run selects all)", () => {
    const { unmount } = renderFilter();
    // 同期前は永続化されない
    expect(localStorage.getItem("filterState")).toBeNull();

    act(() => {
      api.syncAvailableDirectories(["/videos", "/nas"], []);
    });
    expect(screen.getByTestId("dirs")).toHaveTextContent("/videos,/nas");
    expect(storedSelectedDirectories()).toEqual(["/videos", "/nas"]);

    // 再起動をシミュレートしても選択が維持される
    unmount();
    renderFilter();
    act(() => {
      api.syncAvailableDirectories(["/videos", "/nas"], []);
    });
    expect(screen.getByTestId("dirs")).toHaveTextContent("/videos,/nas");
  });

  it("keeps an intentionally empty selection across restarts", () => {
    const { unmount } = renderFilter();
    act(() => {
      api.syncAvailableDirectories(["/videos"], []);
    });
    fireEvent.click(screen.getByRole("button", { name: "deselect all" }));
    expect(screen.getByTestId("dirs")).toHaveTextContent("");
    expect(storedSelectedDirectories()).toEqual([]);

    unmount();
    renderFilter();
    act(() => {
      api.syncAvailableDirectories(["/videos"], []);
    });
    expect(screen.getByTestId("dirs")).toHaveTextContent("");
  });

  it("remembers a temporarily offline directory and restores it when reconnected", () => {
    renderFilter();
    act(() => {
      api.syncAvailableDirectories(["/videos", "/nas"], []);
    });
    expect(screen.getByTestId("dirs")).toHaveTextContent("/videos,/nas");

    // 再接続前の状態で一度アンマウントしても、オフライン選択が保存されている
    act(() => {
      api.syncAvailableDirectories(["/videos", "/nas"], ["/nas"]);
    });
    expect(screen.getByTestId("dirs")).toHaveTextContent("/videos");
    expect(storedSelectedDirectories()).toEqual(["/videos", "/nas"]);

    act(() => {
      api.syncAvailableDirectories(["/videos", "/nas"], []);
    });
    expect(screen.getByTestId("dirs")).toHaveTextContent("/videos,/nas");
    expect(storedSelectedDirectories()).toEqual(["/videos", "/nas"]);
  });

  it("auto-selects newly added directories and forgets removed directories", () => {
    renderFilter();
    act(() => {
      api.syncAvailableDirectories(["/videos"], []);
    });
    expect(screen.getByTestId("dirs")).toHaveTextContent("/videos");

    act(() => {
      api.syncAvailableDirectories(["/videos", "/new"], []);
    });
    expect(screen.getByTestId("dirs")).toHaveTextContent("/videos,/new");

    act(() => {
      api.syncAvailableDirectories(["/new"], []);
    });
    expect(screen.getByTestId("dirs")).toHaveTextContent("/new");
    expect(storedSelectedDirectories()).toEqual(["/new"]);
  });

  it("selects all available directories when loading with saving disabled", () => {
    localStorage.setItem("saveFilterState", "false");
    renderFilter();
    act(() => {
      api.syncAvailableDirectories(["/videos", "/nas"], ["/nas"]);
    });
    expect(screen.getByTestId("save-enabled")).toHaveTextContent("false");
    expect(screen.getByTestId("dirs")).toHaveTextContent("/videos");
    expect(localStorage.getItem("filterState")).toBeNull();
  });

  it("clears persisted filter state when saving is disabled", () => {
    renderFilter();
    act(() => {
      api.syncAvailableDirectories(["/videos"], []);
    });
    expect(localStorage.getItem("filterState")).not.toBeNull();

    act(() => {
      api.setSaveEnabled(false);
    });
    expect(localStorage.getItem("filterState")).toBeNull();
    expect(localStorage.getItem("saveFilterState")).toBe("false");
    expect(screen.getByTestId("save-enabled")).toHaveTextContent("false");
  });
});
