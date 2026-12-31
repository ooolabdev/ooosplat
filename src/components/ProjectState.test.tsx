// @vitest-environment jsdom
import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it } from 'vitest';
import { ProjectState } from './ProjectState';

function renderState(status: string, label: string, progress?: number | null, className?: string) {
  const host = document.createElement('div');
  host.innerHTML = renderToStaticMarkup(
    <ProjectState status={status} label={label} progress={progress} className={className} />,
  );
  return host.querySelector<HTMLElement>('[role="status"]')!;
}

it.each([
  ['completed', '已完成', 'good'],
  ['waiting', '等待 Agent 审核', 'waiting'],
  ['interrupted', '已中断', 'waiting'],
  ['cancelled', 'Cancelled', 'waiting'],
  ['queued', 'Queued', 'waiting'],
  ['failed', 'Failed', 'error'],
  ['standby', '待命', 'idle'],
])('keeps the exact %s label and a single decorative icon', (status, label, tone) => {
  const state = renderState(status, label, 77);
  expect(state.matches('.run-state:not(.active)')).toBe(true);
  expect(state.textContent).toBe(label);
  expect(state.getAttribute('aria-label')).toBe(label);
  expect(state.dataset.status).toBe(status);
  expect(state.querySelectorAll(`.state-glyph.${tone}[aria-hidden=true] > :is(svg, i)`)).toHaveLength(1);
  expect(state.querySelector('.progress-ring')).toBeNull();
});

it.each([
  ['starting', null, '4'],
  ['running', 62.1, '62.1'],
  ['cancelling', 1000, '100'],
  ['running', Number.NaN, '4'],
  ['preparing', -3, '4'],
] as const)('bounds the %s progress mark while retaining the label', (status, progress, amount) => {
  const state = renderState(status, 'In progress', progress, 'run-state');
  expect(state.matches('.run-state.active')).toBe(true);
  expect(state.querySelector('.progress-ring .ring-value')?.getAttribute('stroke-dasharray')).toBe(`${amount} 100`);
  expect(state.textContent).toBe('In progress');
});

it('uses the row selector without also becoming a header status', () => {
  const state = renderState('running', '运行中', 23, 'status-copy');
  expect(state.matches('.status-copy:not(.run-state)')).toBe(true);
});
