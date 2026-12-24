import { Page } from '@playwright/test';

export const ADMIN = { login: process.env.SF_LOGIN ?? 'admin', mdp: process.env.SF_MDP ?? 'azerty' };
export const MUSICIEN = { login: 'bob', mdp: process.env.SF_BOB_MDP ?? 'azerty' };

export async function seConnecter(page: Page, u = ADMIN) {
  await page.getByLabel('Identifiant').fill(u.login);
  await page.getByLabel('Mot de passe').fill(u.mdp);
  await page.getByRole('button', { name: 'Se connecter' }).click();
}
