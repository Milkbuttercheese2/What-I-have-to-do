/* 종료 플러시(quit.js)와 문서 탭 설정 — 고른 파일·펼친 폴더·문서 폴더 목록은 0.8초 모아서 저장한다(docs.js saveSettings).
   그 전에 끄면 그 변경이 사라졌다(폴더 이름을 바꾸고 바로 끄면 업무 링크는 새 경로, 문서 폴더 목록은 옛 경로로 남는다).
   quit.js 는 한 실행에 한 번만 끄므로 quit.test.js 와 파일을 나눈다. */
import {test, mock} from 'node:test';
import assert from 'node:assert/strict';
import {setupEnv} from '../helpers/env.js';

mock.timers.enable({apis:['setTimeout','setInterval']});
const env = setupEnv();
const {S} = await import('../../src/state.js');
const {initQuit} = await import('../../src/quit.js');
const {initDocs, setNoteFold} = await import('../../src/docs.js');
initDocs(); initQuit();

test('종료 요청: 모아 두고 아직 보내지 않은 문서 탭 설정도 저장한 뒤 끈다', async () => {
  await env.resetS(); S.loaded = true;
  setNoteFold(true);
  assert.ok(!env.invokeCalls.some(c => c.cmd === 'save_settings'), '아직 모으는 중');
  env.fireEvent('wmhh://request-quit');
  for(let i=0;i<5;i++){ mock.timers.tick(100); await env.flush(4); }
  const cmds = env.invokeCalls.map(c => c.cmd), at = cmds.lastIndexOf('save_settings');
  assert.ok(at >= 0 && env.invokeCalls[at].args.settings.docNoteFold === true);
  assert.ok(cmds.indexOf('quit_now') > at);
});
