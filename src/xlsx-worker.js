/* 엑셀로 내보내기를 화면 스레드 밖에서 만든다 — 업무 1만 건이면 몇 초 걸려 그동안 화면이 멈췄다.
   backup.js 가 업무 목록·지금 시각·보드 배치를 보내면 .xlsx 바이트를 돌려준다. 만드는 일은 화면에서 만들 때와 같은 xlsx-export.js 다.
   classic 워커인 까닭: SheetJS(vendor/xlsx.full.min.js)가 모듈이 아니라 importScripts 로 읽어야 한다. */
self.onmessage = async e => {
  try{
    const {items, now, mode}=e.data, onStep=()=>self.postMessage({step:1});   // backup.js 의 '멈춤' 시간 재기를 되돌린다
    onStep();
    importScripts('vendor/xlsx.full.min.js');
    const [{buildXlsxStream}, {setPlaceMode}]=await Promise.all([import('./xlsx-export.js'), import('./placement.js')]);
    setPlaceMode(mode); onStep();
    const bytes=await buildXlsxStream(self.XLSX, items, {now, onStep});
    self.postMessage({bytes}, [bytes.buffer]);
  }catch(err){ self.postMessage({error:String(err&&err.message||err)}); }
};
