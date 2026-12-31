// @vitest-environment jsdom
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, expect, it } from 'vitest';
import { LanguageProvider } from '../i18n';
import type { ProjectSummary } from '../types/pipeline';
import { ProjectResultStats } from './ProjectResultStats';

const project: ProjectSummary = {
  id: 'capture', name: 'Garden', status: 'completed', projectPath: 'E:/Projects/Garden',
  finalPly: 'E:/Projects/Garden/final.ply', fileSize: 1024 ** 2, splatCount: 1200,
  createdAt: '2026-11-01T00:00:00Z', completedAt: '2026-11-01T00:01:00Z', durationMs: 60000,
  quality: 'balanced', sourceName: 'capture.mov', registeredRatio: null, points3d: null, failureMessage: null,
};

afterEach(() => localStorage.removeItem('ooo-splat-language'));

function renderStats(overrides: Partial<ProjectSummary>, customTraining?: boolean, locale = 'zh-CN') {
  localStorage.setItem('ooo-splat-language', locale);
  const host = document.createElement('div');
  host.innerHTML = renderToStaticMarkup(<LanguageProvider>
    <ProjectResultStats project={{ ...project, ...overrides }} customTraining={customTraining} />
  </LanguageProvider>);
  return host;
}

it('shows only the recorded preset or explicit custom training in the result metrics', () => {
  const tier = (host: HTMLElement) => host.querySelector('.model-metrics > div:last-child dd')?.textContent;
  expect(tier(renderStats({}))).toBe('平衡');
  expect(tier(renderStats({ quality: 'high' }, false, 'en'))).toBe('Detailed');
  expect(tier(renderStats({}, true))).toBe('自定义');
  expect(tier(renderStats({ quality: null }, true, 'en'))).toBe('Custom');
  expect(tier(renderStats({ quality: null }))).toBe('—');
});

it('does not give an imported result a generation preset', () => {
  const host = renderStats({ taskKind: 'import', modelFormat: 'ply' }, true);
  expect(host.querySelectorAll('.project-detail-stats > div')).toHaveLength(4);
  expect(host.textContent).not.toMatch(/档位|平衡|自定义/);
});

it.each([{ adoptedArtifactId: 'trained' }, { taskKind: 'steps' }] as const)(
  'requires an explicit desktop custom flag on a separate model (%j)', overrides => {
    expect(renderStats(overrides).textContent).not.toMatch(/档位|平衡|自定义/);
    const current = renderStats(overrides, true);
    expect(current.querySelector('.project-model-summary .project-tier-line b')?.textContent).toBe('自定义');
    expect(current.querySelector('.model-metrics')).toBeNull();
    expect(renderStats({ ...overrides, finalPly: null }, true).textContent).toBe('');
  },
);
