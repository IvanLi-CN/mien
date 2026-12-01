import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TransportProvider } from "../../transport/context";
import type { ControlTransport } from "../../transport/types";
import { ActivityPage } from "../activity";

function createTransport(command: ControlTransport["command"]): ControlTransport {
  return { command, subscribe: async () => () => undefined };
}

function createCommandMock(implementation: (name: string, args?: unknown) => Promise<unknown>) {
  const mock = vi.fn(implementation);
  return { mock, command: mock as unknown as ControlTransport["command"] };
}

function renderPage(command: ControlTransport["command"]) {
  return render(
    <TransportProvider value={createTransport(command)}>
      <ActivityPage />
    </TransportProvider>,
  );
}

function event(sequence: number, type: string, extra: Record<string, unknown> = {}) {
  return {
    id: `evt-${sequence}`,
    sequence,
    type,
    ts: `2026-11-30T10:0${sequence}:00Z`,
    payload: {
      runtimeId: "rt-1",
      profileId: "01ABC",
      state: "running",
      isolation: "enforced",
      ...extra,
    },
  };
}

describe("ActivityPage", () => {
  it("renders the empty state when nothing has happened yet", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "events_list") return [];
      if (name === "audit_events") return [];
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() =>
      expect(
        screen.getByText("还没有运行时事件。启动一个档案后，这里会记录启动、停止与崩溃。"),
      ).toBeInTheDocument(),
    );
  });

  it("orders events newest first regardless of the list order", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "events_list") {
        return [
          event(1, "runtime.started"),
          event(3, "runtime.crashed"),
          event(2, "runtime.running"),
        ];
      }
      if (name === "audit_events") return [];
      throw new Error(`unexpected command: ${name}`);
    });
    const { container } = renderPage(command);

    await waitFor(() => expect(container.querySelectorAll(".event-row")).toHaveLength(3));
    const sequences = [...container.querySelectorAll(".event-row__seq")].map(
      (node) => node.textContent,
    );
    expect(sequences).toEqual(["3", "2", "1"]);
  });

  it("gives crash and failure their own tone instead of one grey", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "events_list") {
        return [
          event(1, "runtime.crashed"),
          event(2, "runtime.failed", { errorCode: "KERNEL_NOT_FOUND" }),
          event(3, "runtime.stopped"),
        ];
      }
      if (name === "audit_events") return [];
      throw new Error(`unexpected command: ${name}`);
    });
    const { container } = renderPage(command);

    await waitFor(() => expect(container.querySelectorAll(".event-row")).toHaveLength(3));
    expect(container.querySelector(".event-row--warn")).toHaveTextContent("runtime.crashed");
    expect(container.querySelector(".event-row--bad")).toHaveTextContent("runtime.failed");
    expect(container.querySelector(".event-row--neutral")).toHaveTextContent("runtime.stopped");
  });

  it("surfaces the stable error code and offers a retry", async () => {
    let attempts = 0;
    const { command } = createCommandMock(async (name) => {
      if (name === "audit_events") return [];
      if (name === "events_list") {
        attempts += 1;
        if (attempts === 1) throw { code: "EVENT_TICKET_INVALID", message: "bad ticket" };
        return [];
      }
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() =>
      expect(screen.getByRole("alert")).toHaveTextContent("EVENT_TICKET_INVALID"),
    );
    fireEvent.click(screen.getByRole("button", { name: "刷新" }));
    await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
  });
});

describe("ActivityPage audit filters (UI-013)", () => {
  const audit = [
    {
      id: "a1",
      actor: "admin",
      event_type: "profile.kernel_migrated",
      profile_id: "01ABC",
      action: "profile.kernel_migrated",
      target: "profile:01ABC",
      result: "ok",
      request_id: "r1",
      created_at: "2026-01-01T00:00:00Z",
    },
  ];

  it("sends the typed filters to the audit command", async () => {
    const calls: unknown[] = [];
    const { command } = createCommandMock(async (name, args) => {
      if (name === "events_list") return [];
      if (name === "audit_events") {
        calls.push(args);
        return audit;
      }
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() => expect(screen.getByText("审计事件")).toBeInTheDocument());
    fireEvent.change(screen.getByLabelText("事件类型"), {
      target: { value: "profile.kernel_migrated" },
    });

    await waitFor(() => {
      const filtered = calls.at(-1) as { filter?: Record<string, string> } | undefined;
      expect(filtered?.filter?.event_type).toBe("profile.kernel_migrated");
    });
    // 精确事件名原样显示；它同时是事件类型与动作，因此会出现多次。
    expect(screen.getAllByText("profile.kernel_migrated").length).toBeGreaterThan(0);
  });

  it("shows an explanation instead of a blank audit list", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "events_list") return [];
      if (name === "audit_events") return [];
      if (name === "audit_events") return [];
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() =>
      expect(
        screen.getByText("还没有审计事件。创建、迁移或归档档案后，这里会记录动作与结果。"),
      ).toBeInTheDocument(),
    );
  });
});
