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
      if (name === "audit_events") return { items: [], next_cursor: null };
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
      if (name === "audit_events") return { items: [], next_cursor: null };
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
      if (name === "audit_events") return { items: [], next_cursor: null };
      throw new Error(`unexpected command: ${name}`);
    });
    const { container } = renderPage(command);

    await waitFor(() => expect(container.querySelectorAll(".event-row")).toHaveLength(3));
    expect(container.querySelector(".event-row--warn")).toHaveTextContent("runtime.crashed");
    expect(container.querySelector(".event-row--bad")).toHaveTextContent("runtime.failed");
    expect(container.querySelector(".event-row--neutral")).toHaveTextContent("runtime.stopped");
  });

  it("surfaces the stable error code and offers a retry", async () => {
    // 错误路径必须用真正会失败的源来驱动：`events_list` 是桌面专属命令，
    // 在服务端失败属于正常降级，不该让整页报错。
    let attempts = 0;
    const { command } = createCommandMock(async (name) => {
      if (name === "events_list") return [];
      if (name === "audit_events") {
        attempts += 1;
        if (attempts === 1) throw { code: "STORAGE_BUSY", message: "database is busy" };
        return { items: [], next_cursor: null };
      }
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("STORAGE_BUSY"));
    fireEvent.click(screen.getByRole("button", { name: "刷新" }));
    await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
  });

  it("degrades to the audit list when the desktop-only event feed is absent", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "events_list") {
        throw { code: "COMMAND_UNSUPPORTED", message: "desktop-only" };
      }
      if (name === "audit_events") {
        return {
          items: [
            {
              id: "a1",
              actor: "admin",
              event_type: "profile.created",
              profile_id: "01ABC",
              action: "profile.created",
              target: "01ABC",
              result: "success",
              request_id: "req-1",
              metadata: {},
              created_at: "2026-11-30T10:00:00Z",
            },
          ],
          next_cursor: null,
        };
      }
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    // 审计部分照常显示，且不因为一个宿主专属命令缺失就弹错误。
    await waitFor(() => expect(screen.getAllByText("profile.created").length).toBeGreaterThan(0));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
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
        return { items: audit, next_cursor: null };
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

  it("appends the next page without repeating rows", async () => {
    // UI-013 的「分页无重复遗漏」：游标由服务端给，续页只追加，
    // 同一行重放时按 id 去重。
    const firstRow = {
      id: "audit-1",
      actor: "admin",
      event_type: "page-one-marker",
      profile_id: "01ABC",
      action: "page-one-marker",
      target: "01ABC",
      result: "ok",
      request_id: "req-1",
      metadata: {},
      created_at: "2026-11-30T10:00:00Z",
    };
    const secondRow = {
      ...firstRow,
      id: "audit-2",
      event_type: "page-two-marker",
      action: "page-two-marker",
      request_id: "req-2",
      created_at: "2026-11-29T10:00:00Z",
    };
    let page = 0;
    const { command } = createCommandMock(async (name, args) => {
      if (name === "events_list") return [];
      if (name === "audit_events") {
        const cursor = (args as { cursor?: unknown } | undefined)?.cursor;
        if (!cursor) {
          page += 1;
          return {
            items: [firstRow],
            // 游标是不透明字符串；界面只负责原样回传。
            next_cursor: "cursor-page-1",
          };
        }
        // 第二页故意重放第一行，验证按 id 去重。
        return { items: [firstRow, secondRow], next_cursor: null };
      }
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    // 先等首屏数据落地，再找按钮：`reload` 同时拉 runtime 与 audit 两个源。
    await waitFor(() => expect(screen.getAllByText("page-one-marker").length).toBeGreaterThan(0));
    const beforeCount = screen.getAllByText("page-one-marker").length;
    const more = await screen.findByRole("button", { name: "加载更多" });

    fireEvent.click(more);

    await waitFor(() => {
      // 去重后第二行出现，且第一行没有变成两条重复。
      expect(screen.getAllByText("page-two-marker").length).toBeGreaterThan(0);
      expect(screen.getAllByText("page-one-marker")).toHaveLength(beforeCount);
    });
    expect(page).toBe(1);
    expect(screen.queryByRole("button", { name: "加载更多" })).toBeNull();
  });

  it("shows an explanation instead of a blank audit list", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "events_list") return [];
      if (name === "audit_events") return { items: [], next_cursor: null };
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
