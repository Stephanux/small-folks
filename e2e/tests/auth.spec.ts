import { test, expect } from '@playwright/test';
import { seConnecter } from './helpers';

test('page protégée : redirection vers /login puis retour', async ({ page }) => {
  await page.goto('/users');
  await expect(page).toHaveURL(/\/login\?next=\/users/);
  await seConnecter(page);
  await expect(page).toHaveURL(/\/users$/);
  await expect(page.getByRole('cell', { name: 'Administrateur' }).first()).toBeVisible();
});

test('mauvais mot de passe : message d’erreur', async ({ page }) => {
  await page.goto('/login');
  await seConnecter(page, { login: 'admin', mdp: 'faux' });
  await expect(page).toHaveURL(/error=1/);
  await expect(page.getByText('Identifiants incorrects')).toBeVisible();
});

test('nouvel essai après un échec : arrivée sur /index', async ({ page }) => {
  await page.goto('/login');
  await seConnecter(page, { login: 'admin', mdp: 'faux' });
  await seConnecter(page);
  await expect(page).toHaveURL(/\/index$/);
});

test('/api/me renvoie le bon identifiant', async ({ page }) => {
  await page.goto('/login');
  await seConnecter(page);
  await expect(page).toHaveURL(/\/index$/);
  const moi = await (await page.request.get('/api/me')).json();
  expect(moi.login).toBe('admin');
  expect(moi.id_users).toBeGreaterThan(0);
});

test('logout : la session n’est plus valable', async ({ page }) => {
  await page.goto('/login');
  await seConnecter(page);
  await expect(page).toHaveURL(/\/index$/);
  await page.goto('/logout');
  await page.goto('/users');
  await expect(page).toHaveURL(/\/login/);
});
