// Executed in a clean, nonpersistent WebKit test view, never in the user's profile.
const log = message => window.webkit.messageHandlers.test.postMessage(message);
const wait = ms => new Promise(resolve => setTimeout(resolve,ms));
const q = selector => document.querySelector(selector);
const action = a => q('[data-action="'+a+'"]');
const click = a => {
  const button = action(a);
  if (!button || button.disabled) throw Error("unavailable "+a);
  button.click();
};
const assert = (ok,why) => {if (!ok) throw Error(why)};
const until = async (test,why,ms=12000) => {
  const end = Date.now()+ms;
  while (!test()) {
    if (Date.now() > end) throw Error(why+" "+(q(".results")?.textContent?.slice(0,320)??"")+" "+q("#toast")?.textContent+" "+testErrors.join(","));
    await wait(60);
  }
};
const snapshot = async name => {
  window.snapshotDone=false; await document.fonts.ready; await wait(350); log(name);
  await until(()=>window.snapshotDone,"snapshot");
};
try {
  await until(()=>action("sample"),"welcome");
  assert(!document.body.hasAttribute("inert"),"tools registered at first paint");
  const visible = el => !!el?.getClientRects().length;
  const needsPDF = ["edit","mark","sign","forms","ocr","export","all","undo","redo"];
  const home = () => {
    assert(!visible(q("#rail")) && !visible(q("#tabs")), "document chrome at home");
    for (const id of needsPDF) assert(!visible(action(id)), "premature tool "+id);
    for (const id of ["merge","imagesToPdf","flows","scan","settings","theme","sample","open"]) assert(visible(action(id)) && !action(id).disabled,"missing "+id);
    assert(![...document.querySelectorAll("button:disabled")].some(visible), "disabled control at home");
  };
  home();
  click("flows");
  assert(!visible(action("flowRun")) && !visible(action("flowSave")),"empty flow");
  click("flowAdd");assert(!visible(action("flowRun")) && visible(action("flowSave")),"batch requires files");click("close");
  assert(q("#welcome").scrollWidth <= q("#welcome").clientWidth + 2 && action("sample").getBoundingClientRect().top > 0, "welcome fit");
  if (document.body.classList.contains("dark")) click("theme");
  for (const [lang, label] of [["ja","ファイルを開く"], ["en","Open file"], ["ru","Открыть файл"]]) {
    assert(!q("header [data-action^='language:']"),"language only in settings");
    click("settings");
    const picker = q("#interfaceLanguage");
    picker.value = lang;
    picker.dispatchEvent(new Event("change"));
    click("close"); await wait(100);
    assert(document.documentElement.lang === lang && action("open").innerText.trim().includes(label),"welcome language "+lang);
    home();
  }
  click("merge");assert(!visible(action("doMerge")),"empty merge");click("close");
  click("imagesToPdf");assert(!visible(q("dialog button.primary")),"empty images");click("close");
  click("scan");assert(!visible(q("dialog button.primary")) && !visible(q("[data-capture]")),"empty scan");click("close");
  if (!window.denied && !window.offlineTest && !sessionStorage.getItem("restarted")) {
    const pdf = new File([await (await fetch("./sample/guide-japan.pdf")).arrayBuffer()],"drag.pdf",{type:"application/pdf"});
    const drop = (...files) => {
      const dt=new DataTransfer();
      files.forEach(file=>dt.items.add(file));
      q("#dropZone").dispatchEvent(new DragEvent("drop",{dataTransfer:dt,bubbles:true,cancelable:true}));
    };
    assert(q("#openFile").accept.includes(".docx"),"DOCX picker");
    drop(new File(["# Заголовок\nТекст"], "notes.MD"));
    await until(()=>visible(q(".closeDoc")) && visible(action("forms")) && q(".base")?.width>50,"document import");
    q(".closeDoc").click();await until(()=>visible(q("#dropZone")),"close import");
    drop(pdf,pdf);await until(()=>visible(action("doMerge")),"multiple PDFs open merge");
    assert(q("#mergeList").querySelectorAll("[data-action^=mergeRemove]").length === 2,"two PDFs");
    click("mergeRemove:0");assert(!visible(action("doMerge")),"one PDF left");
    click("close");home();
    drop(pdf);await until(()=>visible(q(".closeDoc")) && visible(action("forms")),"single PDF");
    assert(!q(".tab"),"no duplicate document after drop");
    q(".closeDoc").click();await until(()=>visible(action("open")),"back home");home();
  }
  log("start screen tools OK");
  click("sample");
  await until(()=>q(".base")?.width>50 && q(".base").width!==300 && q(".selFrame") && q("#count").textContent === "6","sample");
  await wait(500);
  const rect=q(".base").getBoundingClientRect();
  assert(rect.y>0 && rect.bottom<innerHeight && rect.x>=0,"page fit");
  assert(q(".base").getContext("2d").getImageData(10,10,1,1).data[3]>0, "blank page");
  for (const id of ["edit","mark","sign","forms","ocr","export","all"]) assert(visible(action(id)) && !action(id).disabled,"ready action "+id);
  log("sample "+innerWidth+" "+innerHeight+" "+q("#inspector").innerText.slice(0,55));
  if (window.denied) {
    click("sign");assert(!visible(q("#keepSign")),"unavailable storage hidden");click("close");
    assert(!testErrors.length,testErrors.join(","));
    return "PASS storage denied";
  }
  if (sessionStorage.getItem("restarted")) {
    click("sign"); q("#signModes").children[3].click();
    assert(q(".useSign"),"sample after restart");
    q(".useSign").click();await until(()=>action("remember"),"insert saved on reload");
    assert(!testErrors.length,testErrors.join(","));
    if (window.offlineTest) {
      assert(navigator.serviceWorker.controller,"offline SW");
      const probe = await fetch("/verify-no-server-"+Date.now()).catch(()=>null);
      assert(!probe,"server still running");
      click("ocr");q("dialog input[type=checkbox]").checked=false;q("dialog button.primary").click();
      await until(()=>q("#toast").textContent.includes("Распознавание завершено"),"offline OCR",30000);
      assert(!testErrors.length,testErrors.join(","));
      click("all");click("tool:compress");click("doCompress");
      await until(()=>!q("dialog").open,"compress");
      let downloaded;
      const urls=new Map(),createURL=URL.createObjectURL.bind(URL);
      URL.createObjectURL=blob=>{const url=createURL(blob);urls.set(url,blob);return url};
      document.addEventListener("click",event=>{
        if(event.target instanceof HTMLAnchorElement && event.target.download) {
          event.preventDefault();
          downloaded=urls.get(event.target.href).arrayBuffer();
        }
      });
      click("export");click("out:pdf");
      await until(()=>downloaded,"offline download",30000);
      assert(new TextDecoder().decode((await downloaded).slice(0,5))==="%PDF-","offline PDF");
      assert(!testErrors.length,testErrors.join(","));
      log("offline document + OCR + compression + PDF OK");
    }
    if (window.fude) {
      click("file");click("fileCommand:settings");click("showRecovery");
      await until(()=>q('#recoveryList [data-action^="restoreCopy:"]'),"recovery list");
      q('#recoveryList [data-action^="restoreCopy:"]').click();
      await until(()=>!q("dialog").open,"restore copy");
      const state=window.fude.store.get();
      const restored=state.docs.find(d=>d.id===state.active);
      assert(Object.values(restored.snapshot.view.objects).flat().some(o=>o.name==="Образец"),"restored signature");
      log("IndexedDB recovery after reload OK");
    }
    log("after reload OK");
    return "PASS";
  }
  await snapshot("light");
  click("theme");await snapshot("dark");click("theme");
  click("sign");await until(()=>q("#signPad"),"signature");
  assert(q("#signModes").children.length === 3 && !visible(q("#insertSign")), "new signature actions");
  await snapshot("sign");
  const mode=i=>q("#signModes").children[i].click();
  const pad=q("#signPad"),box=pad.getBoundingClientRect();
  const stroke=type=>{
    for(const [event,x,y] of [["pointerdown",0.1,0.6],["pointermove",0.35,0.2],["pointermove",0.6,0.8],["pointerup",0.9,0.65]])
      pad.dispatchEvent(new PointerEvent(event,{pointerType:type,pointerId:1,button:0,clientX:box.left+x*box.width,clientY:box.top+y*box.height}));
  };
  stroke("mouse");stroke("touch");q("#undoInk").click();assert(!q("#insertSign").disabled,"undo stroke");
  q("#clearInk").click();assert(!visible(q("#insertSign")),"clear");
  stroke("pen");q("#insertSign").click();await until(()=>action("remember"),"ink");
  assert(!localStorage.getItem("fude-pdf.signatures.v1"),"implicit signature storage");
  const widthInput=q('[data-prop="w"]');widthInput.value="150";widthInput.dispatchEvent(new Event("change",{bubbles:true}));
  await until(()=>q('[data-prop="w"]')!==widthInput,"change width");
  assert(+q('[data-prop="w"]').value===150,"ink width");
  click("sign");mode(1);
  q("#signName").value="Образец";
  q("#signName").dispatchEvent(new Event("input"));
  q("#keepSign").click();q("#insertSign").click();
  await until(()=> !q("dialog").open && action("remember"),"insert sign");
  log("typed signature inserted");
  click("undo");await until(()=>!action("remember"),"undo");
  click("redo");await wait(250);
  click("sign");mode(3);assert(q(".useSign"),"saved");click("close");
  click("file");click("fileCommand:settings");
  assert(!visible(action("recentFiles")), "sample should not appear in recents");
  const language=q("#interfaceLanguage");
  for (const lang of ["en","ja","ru"]) {
    language.value=lang;language.dispatchEvent(new Event("change"));await wait(50);
    assert(document.documentElement.lang===lang && action("export").getAttribute("aria-label")===(lang==="en"?"Export":lang==="ja"?"書き出し":"Экспорт"),"language "+lang);
  }
  click("close");
  click("all");assert(document.activeElement.id==="filter","catalog focus");assert(!action("tool:archive"),"unsupported archive");click("tool:rotate");
  assert(q("dialog").open,"rotate");click("close");
  click("export");assert(action("out:pdf"),"export");click("close");
  if (window.fude) {
    const {downloadSink}=await import("/src/ui/dom.ts");
    const files=[]; downloadSink.save=f=>files.push(f);
    click("export");click("out:pdf");await until(()=>files.length===1,"save PDF");
    assert(new TextDecoder().decode(files[0].bytes.slice(0,5))==="%PDF-","pdf magic");
    log("PDF "+files[0].bytes.length);
    click("export");click("out:png");await until(()=>files.length===2,"save PNG");
    assert(files[1].bytes[0]===137,"PNG magic");
    log("PNG "+files[1].bytes.length);
    await window.fude.openDocument(files[0]);
    await until(()=>qAll(".tab").length===2 && q(".base")?.width>50 && q(".base").width!==300,"tabs");
    click("sign");mode(3);q(".useSign").click();
    await until(()=>action("remember"),"reuse");
    log("second document + saved signature");
    click("sign");mode(3);q(".savedSign .danger").click();q(".savedSign .danger").click();
    assert(!q(".useSign"),"sample removed");click("close");assert(action("remember"),"placed signature remains");
    const openFile=file=>{const dt=new DataTransfer();dt.items.add(file);q("#openFile").files=dt.files;q("#openFile").dispatchEvent(new Event("change"))};
    const currentDoc=()=>window.fude.store.get().docs.find(d=>d.id===window.fude.store.get().active);
    const fixture=async name=>{
      const response=await fetch("/@fs/"+TEST_FIXTURES+"/"+name+".pdf");
      assert(response.ok,"fixture "+name);
      return new File([await response.blob()],name+".pdf",{type:"application/pdf"});
    };
    const open=async name=>{openFile(await fixture(name));await wait(300);await until(()=>currentDoc()?.status!=="opening","load "+name)};
    const attach=(input, ...files)=>{const dt=new DataTransfer();files.forEach(f=>dt.items.add(f));input.files=dt.files;input.dispatchEvent(new Event("change"))};
    const previous=currentDoc().id;
    await open("corrupted-garbage");assert(currentDoc()?.id===previous,"corrupt file recovery");
    await open("encrypted-user");await until(()=>q("#pwd"),"password");
    q("#pwd").value="secret";click("pwdOpen");await until(()=>currentDoc()?.status==="ready"&&!q("dialog").open,"password open");
    click("all");click("tool:compare");
    q("#currentPassword").value="secret";q("#otherPassword").value="secret";
    attach(q('dialog input[type=file]'),await fixture("encrypted-user"));q("dialog button.primary").click();
    await until(()=>q(".results")?.textContent.includes("Различий в проверенном содержимом"),"protected comparison",32000);click("close");
    log("corrupt + encrypted OK");
    await open("mixed-sizes");

    click("all");click("tool:organize");const first=currentDoc().snapshot.view.pages[0];
    click("orgRotate:"+first.id); await until(()=>currentDoc().snapshot.view.pages[0].rotation!==first.rotation,"rotate");
    click("orgDown:"+first.id); await until(()=>currentDoc().snapshot.view.pages[1].id===first.id,"move");
    click("close");click("undo");await until(()=>currentDoc().snapshot.view.pages[0].id===first.id,"undo reorder");
    click("redo");await until(()=>currentDoc().snapshot.view.pages[1].id===first.id,"redo reorder");
    click("export");click("out:pdf");await until(()=>files.length===3,"save reordered");
    log("rotate + reorder OK");
    await open("AcroFormsBasicFields");
    click("forms");click("fields");click("fieldList");
    assert(currentDoc().snapshot.view.fields.length>0 && action("fieldGo:0"),"field list");click("close");
    await open("Annotations");
    await until(()=>q('.linkHit[href="#"]'),"PDF link");
    log("original annotation OK");
    await open("cyrillic-text");
    const word="а";
    window.dispatchEvent(new KeyboardEvent("keydown",{key:"f",ctrlKey:true,bubbles:true}));
    q("#findText").value=word;click("findNext");
    await until(()=>q("#searchStatus")?.textContent.includes("Результат"),"search "+word);click("close");
    log("forms + Cyrillic search OK");
    click("all");click("tool:metadata");q("#meta-title").value="Тест";click("saveMetadata");
    await until(()=>currentDoc().snapshot.view.metadata.title==="Тест","metadata");
    click("all");click("tool:pageNumbers");click("generatePages");
    await until(()=>!q("dialog").open && Object.keys(currentDoc().snapshot.view.objects).length>0,"numbering");
    await open("scan-150dpi");
    const ocr=()=>{click("ocr");q("dialog input[type=checkbox]").checked=false;q("dialog button.primary").click()};
    ocr();await until(()=>currentDoc()?.busy,"OCR start");click("cancel");
    await until(()=>!currentDoc()?.busy,"OCR cancel",30000);
    assert(!Object.keys(currentDoc().snapshot.view.ocr).length,"cancelled OCR saved");
    ocr();await until(()=>Object.keys(currentDoc().snapshot.view.ocr).length,"OCR",45000);
    log("OCR OK "+JSON.stringify(currentDoc().snapshot.view.ocr));
    click("export");click("out:pdf");await until(()=>files.length===4,"save searchable PDF");
    await window.fude.openDocument(files[3]);click("search");q("#findText").value="а";click("findNext");
    await until(()=>q("#searchStatus")?.textContent.includes("Результат"),"OCR search");click("close");
    const picture=new File([files[1].bytes],"guide.png",{type:"image/png"});
    click("sign");mode(2);attach(q("#signFile"),picture);await until(()=>!q("#insertSign").disabled,"sign image");
    q("#insertSign").click();await until(()=>action("saveObjectImage"),"image placement");
    const {copyObjects,pasteObjects}=await import("/src/viewer/interactions.ts");
    const placed=Object.values(currentDoc().snapshot.view.objects).flat().find(o=>o.kind==="image");
    assert(placed,"placed image");copyObjects([placed]);
    log("signature image OK");
    click("all");click("tool:imagesToPdf");
    attach(q('dialog input[type="file"]'),picture,picture);q("dialog button.primary").click();
    await until(()=>!q("dialog").open && currentDoc()?.snapshot.view.pages.length===2,"images to PDF");
    click("all");click("tool:scan");attach(q('dialog input[type="file"]'),picture);
    await until(()=>q("[data-point]"),"photo corners");
    q("dialog button.primary").click();await until(()=>!q("dialog").open && currentDoc()?.snapshot.view.pages.length===1,"scan from photo");
    const pageId=currentDoc().snapshot.view.pages[0].id;
    assert(await pasteObjects(pageId),"paste across tabs");
    assert(currentDoc().snapshot.view.objects[pageId].some(o=>o.kind==="image"),"image across tabs");
    log("photo + images to PDF OK");
    click("all");click("tool:compare");
    attach(q('dialog input[type=file]'),await fixture("mixed-sizes"));q("dialog button.primary").click();
    await until(()=>q(".changes section"),"differences");click("close");
    log("compare OK");
    click("all");click("tool:flows");click("flowAdd");click("flowSave");click("close");
    click("all");click("tool:flows");click("flowLoad");
    assert(q("#flowSteps").children.length===1,"saved flow");
    attach(q("#flowFiles"),await fixture("cyrillic-text"),await fixture("corrupted-garbage"),await fixture("mixed-sizes"));
    click("flowRun");
    await until(()=>files.length===6 && q("#flowResults").textContent.includes("mixed-sizes.pdf: готово"),"batch");
    assert(q("#flowResults").textContent.includes("corrupted-garbage.pdf:") && !q("#flowResults").textContent.includes("corrupted-garbage.pdf: готово"),"batch error");click("close");
    log("saved flow batch OK");
    click("file"); click("fileCommand:settings"); q('dialog [data-action="privacy:recovery"]').click(); click("close");
    assert(window.fude.store.get().settings.recovery,"opt in recovery");
    function qAll(selector){return document.querySelectorAll(selector)}
  }
  const external=performance.getEntriesByType("resource").filter(i=>/^https?:/.test(i.name)&&new URL(i.name).origin!==location.origin);
  assert(!external.length,"external "+external.map(e=>e.name).join());
  assert(!testErrors.length,testErrors.join(","));
  click("sign");mode(1);
  q("#signName").value="Образец";q("#signName").dispatchEvent(new Event("input"));
  q("#keepSign").click();q("#insertSign").click();
  await until(()=>!q("dialog").open,"save before reload");
  if (window.fude) await wait(2300);
  if (window.offlineTest) await until(()=>navigator.serviceWorker?.controller,"worker activation",30000);
  log("SW "+Boolean(navigator.serviceWorker?.controller));
  sessionStorage.setItem("restarted","yes");
  return "restart";
} catch(e) {log("FAIL "+String(e)+" "+e.stack+" "+testErrors.join(","));throw e}
