// excalidraw.com in its own test browser (never the user's), driven by Playwright. Diagrams go in as pastes.
import { chromium, type Page } from 'playwright-core';
import os from 'node:os';
import path from 'node:path';

const CHROME = process.env.ROBIN_CHROME ?? path.join(os.homedir(),
  'Library/Caches/ms-playwright/chromium-1259/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing');

export async function openCanvas(): Promise<{ paste(json: string): Promise<void>; count(): Promise<number>; shot(file: string): Promise<void>; close(): Promise<void> }> {
  const browser = await chromium.launch({ executablePath: CHROME, headless: process.env.ROBIN_SHOW !== '1', args: ['--window-size=1500,950'] });
  // Headless has its own clipboard, so pasting never touches the user's. A shown browser would use the real one.
  const ctx = await browser.newContext({ viewport: { width: 1480, height: 860 }, permissions: ['clipboard-read', 'clipboard-write'] });
  const page: Page = await ctx.newPage();
  // Excalidraw takes a paste only when the pointer is over bare canvas, and centres it on the pointer.
  const paste = async (t: string) => {
    await page.evaluate((x) => navigator.clipboard.writeText(x), t);
    await page.keyboard.press('ControlOrMeta+V');
    await page.keyboard.press('Escape');   // drop the selection the paste leaves
    await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));   // drawn, not just queued
  };
  await page.goto('https://excalidraw.com', { waitUntil: 'domcontentloaded' });
  await page.waitForSelector('canvas.interactive', { timeout: 30_000 });
  // The welcome screen covers the centre until the canvas holds something: paste one invisible dot off to the side.
  await page.mouse.move(300, 650); await page.mouse.move(310, 660);
  await paste(JSON.stringify({ type: 'excalidraw/clipboard', files: {}, elements: [{ id: 'robin-start', type: 'rectangle', x: 0, y: 0, width: 1, height: 1, angle: 0,
    strokeColor: 'transparent', backgroundColor: 'transparent', fillStyle: 'solid', strokeWidth: 1, strokeStyle: 'solid', roughness: 0, opacity: 0, groupIds: [],
    frameId: null, roundness: null, seed: 1, version: 1, versionNonce: 1, isDeleted: false, boundElements: [], updated: 1, link: null, locked: false }] }));
  await page.waitForTimeout(300);
  await page.mouse.move(740, 470);   // every later paste is centred here
  return {
    paste,
    count: async () => { await page.waitForTimeout(600); return page.evaluate(() => (JSON.parse(localStorage.getItem('excalidraw') ?? '[]') as { isDeleted?: boolean; opacity?: number; type: string; containerId?: string }[])
      .filter((e) => !e.isDeleted && e.opacity !== 0 && !(e.type === 'text' && e.containerId)).length); },   // a box's own label is not counted
    shot: async (file) => { await page.screenshot({ path: file }); },
    close: () => browser.close(),
  };
}
