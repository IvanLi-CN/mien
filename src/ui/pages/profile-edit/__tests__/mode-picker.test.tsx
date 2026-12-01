import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { describe, expect, it, vi } from "vitest";
import { TransportProvider } from "../../../transport/context";
import type { ControlTransport } from "../../../transport/types";
import { ProfileForm } from "../profile-form";

// UI-008：模式选项显示「有头 / 无头 / 伪有头」；后两者显示降低保证；
// 伪有头明确只覆盖 UA，且在没有清单能力时不可选。

const CAPABILITIES = {
  kernelVersion: "148.0.7778.215",
  platform: "macos-arm64",
  sandboxKind: "seatbelt",
  headlessChromeUaPatch: true,
  limitations: [],
  knownIssues: [],
  seedDerived: [],
  networkControls: { dohMode: "disabled", ipv6Mode: "block" },
  platforms: [
    {
      platform: "macos",
      brands: ["Edge"],
      hardwareConcurrency: [12],
      windowSizes: [{ width: 1280, height: 720 }],
      spoofCategories: ["canvas"],
    },
  ],
};

function createTransport(command: ControlTransport["command"]): ControlTransport {
  return { command, subscribe: async () => () => undefined };
}

function renderForm(capabilities: unknown) {
  const command = vi.fn(async (name: string) => {
    if (name === "kernel_capabilities") return capabilities;
    return undefined;
  });
  render(
    <MemoryRouter initialEntries={["/profiles/new"]}>
      <TransportProvider value={createTransport(command as unknown as ControlTransport["command"])}>
        <ProfileForm />
      </TransportProvider>
    </MemoryRouter>,
  );
  return command;
}

describe("ProfileForm mode picker (UI-008)", () => {
  it("offers headful, headless and pseudo-headful", async () => {
    renderForm(CAPABILITIES);
    await waitFor(() => expect(screen.getByLabelText(/伪有头|pseudo/i)).toBeInTheDocument());

    for (const label of [/^有头/, /^无头/, /伪有头/]) {
      expect(screen.getByRole("radio", { name: label })).toBeInTheDocument();
    }
  });

  it("discloses the reduced assurance for headless", async () => {
    renderForm(CAPABILITIES);
    await waitFor(() => expect(screen.getByRole("radio", { name: /^无头/ })).toBeInTheDocument());

    fireEvent.click(screen.getByRole("radio", { name: /^无头/ }));
    const note = await screen.findByText(/降低|reduced|保证/i);
    expect(note).toBeInTheDocument();
  });

  it("limits pseudo-headful to the user agent and says so", async () => {
    renderForm(CAPABILITIES);
    await waitFor(() => expect(screen.getByRole("radio", { name: /伪有头/ })).toBeInTheDocument());

    fireEvent.click(screen.getByRole("radio", { name: /伪有头/ }));
    // 说明只覆盖 UA，不暗示 canvas/WebGL 也被处理。
    expect(await screen.findByText(/UA|User-Agent/i)).toBeInTheDocument();
  });

  it("refuses pseudo-headful when the manifest lacks the UA patch", async () => {
    renderForm({ ...CAPABILITIES, headlessChromeUaPatch: false });
    await waitFor(() => expect(screen.getByRole("radio", { name: /伪有头/ })).toBeDisabled());
  });
});
