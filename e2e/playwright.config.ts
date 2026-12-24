import { defineConfig, devices } from '@playwright/test';

export default defineConfig({
  testDir: './tests',
  reporter: [['list'], ['html', { open: 'never' }]],
  use: {
    baseURL: process.env.BASE_URL ?? 'http://127.0.0.1:8080',
    trace: 'retain-on-failure',
  },
  projects: [{ name: 'chromium', use: { ...devices['Desktop Chrome'] } }],
  // Démarre le serveur (ou réutilise celui déjà lancé)
  webServer: {
    command: './target/release/small-folks',
    cwd: '..',
    url: 'http://127.0.0.1:8080/login',
    reuseExistingServer: true,
    stdout: 'ignore',
  },
});
