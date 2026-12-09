import { expect, test } from "@playwright/test";
import { resolve } from "node:path";

test("local media page gets a closed-shadow button that sends only an extension message", async ({ page }) => {
  await page.addInitScript(() => {
    const messages: unknown[] = [];
    Object.assign(window, { __extensionMessages: messages });
    Object.defineProperty(window, "chrome", {
      configurable: false,
      value: {
        runtime: {
          id: "test-extension",
          sendMessage(message: unknown, callback?: (response: unknown) => void) {
            messages.push(message);
            callback?.({ status: "request accepted" });
          },
          onMessage: { addListener() {} },
        },
      },
    });
  });
  await page.goto("/");
  await page.addScriptTag({ path: resolve("dist/content.js") });
  const control = page.locator("#cdm-media-control");
  await expect(control).toBeAttached();
  expect(await control.evaluate((element) => element.shadowRoot)).toBeNull();
  const viewport = page.viewportSize();
  await page.mouse.click((viewport?.width ?? 1280) - 80, (viewport?.height ?? 720) - 24);
  await expect.poll(() => page.evaluate(() => (window as Window & { __extensionMessages?: unknown[] }).__extensionMessages?.length ?? 0)).toBe(1);
  const message = await page.evaluate(() => (window as Window & { __extensionMessages?: Array<{ type?: string; candidate?: { url?: string } }> }).__extensionMessages?.[0]);
  expect(message?.type).toBe("ADD_MEDIA");
  expect(message?.candidate?.url).toContain("/media/sample.mp4");
});
