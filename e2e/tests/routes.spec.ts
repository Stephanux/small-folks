// Tests générés à partir de config_actions.json : une route ajoutée est testée sans rien écrire.
import { test, expect } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { seConnecter, MUSICIEN } from './helpers';

type Action = { auth?: boolean; roles?: string[]; return_type?: string };
const config: Record<string, Action> = JSON.parse(
  readFileSync(resolve(__dirname, '../../config_actions.json'), 'utf8'));

const routes = Object.entries(config)
  .filter(([cle]) => cle.startsWith('GET/') && !cle.includes(':'))
  .map(([cle, a]) => ({ url: cle.slice(3), ...a }));

for (const r of routes.filter(r => r.auth || r.roles?.length)) {
  test(`anonyme refusé sur ${r.url}`, async ({ request }) => {
    const rep = await request.get(r.url, { maxRedirects: 0 });
    expect(rep.status()).toBe(r.return_type === 'json' ? 401 : 303);
  });
}

for (const r of routes.filter(r => r.roles?.length)) {
  test(`rôle non autorisé : 403 sur ${r.url}`, async ({ page }) => {
    await page.goto('/login');
    await seConnecter(page, MUSICIEN);
    await expect(page).toHaveURL(/\/index$/);
    expect((await page.request.get(r.url)).status()).toBe(403);
  });
}
