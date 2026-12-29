<script data-acowork-bridge="2">
(function(){
  var APP="__APP__";
  var PAGE=(window.parent&&window.parent!==window)?window.parent:null;
  var TAGGED="data-acowork-canvas",observed=null,appReady=false,saidHello=false;
  var pending=null,opened=null,lastDark=null,applied=null,themeTimer=null,seen={};
  var MAX_TRIES=6;
  // Design doc 39: SSE live snapshots from Gateway `/api/apps/__APP__/live`.
  var liveEs=null,livePath=null,liveRev=0;

  function post(m){try{if(PAGE)PAGE.postMessage(m,"*");}catch(e){}}
  function api(){try{return window[APP]||null;}catch(e){return null;}}
  function stopTimer(){if(themeTimer){clearInterval(themeTimer);themeTimer=null;}}

  // Drop Craft's static "Loading …" node if weave left one — Desktop splash
  // owns boot (icon + light bar). Ids like `wordcraft_loading`.
  function dropLoading(){
    try{
      var list=document.querySelectorAll("[id$=\"_loading\"]");
      for(var i=0;i<list.length;i++){
        var n=list[i];
        if(n&&n.parentNode)n.parentNode.removeChild(n);
      }
    }catch(e){}
  }
  dropLoading();

  // WebKit freezes the pointer the moment an element's CSS cursor becomes `none`,
  // and the pointer then cannot leave that element either: a canvas that paints
  // its own cursor froze the pointer for good in Safari, so the app looked hung.
  // Rewriting it after it lands is too late (that still froze); a 1x1 transparent
  // cursor image is the same "no pointer" to the eye and WebKit tracks it (a
  // cursor image from the start never froze — plan/vc-cursor-test.html in
  // vectorcraft-app). The app hides the pointer through winit's
  // `canvas.style.setProperty("cursor", "none")`, so `none` is caught before the
  // DOM ever sees it, with a check on the style attribute as a second net.
  // Bump this rev whenever anything in this bridge changes: ACowork's app_ui cache
  // re-weaves an installed app's index.html only when the woven copy lacks it.
  /*acowork-bridge-rev:4*/
  var NO_POINTER="url(\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==\") 0 0, auto";
  try{
    var decl=CSSStyleDeclaration.prototype,setp=decl.setProperty;
    decl.setProperty=function(name,value,priority){
      if(String(name).toLowerCase()==="cursor"&&value==="none")value=NO_POINTER;
      return arguments.length>2?setp.call(this,name,value,priority):setp.call(this,name,value);
    };
  }catch(e){}
  try{
    var pd=Object.getOwnPropertyDescriptor(CSSStyleDeclaration.prototype,"cursor");
    if(pd&&pd.get&&pd.set){
      Object.defineProperty(CSSStyleDeclaration.prototype,"cursor",{
        configurable:true,enumerable:pd.enumerable,
        get:function(){return pd.get.call(this);},
        set:function(v){pd.set.call(this,v==="none"?NO_POINTER:v);}
      });
    }
  }catch(e){}
  try{
    new MutationObserver(function(list){
      for(var i=0;i<list.length;i++){
        var el=list[i].target;
        try{if(el.style&&el.style.cursor==="none")el.style.cursor=NO_POINTER;}catch(e2){}
      }
    }).observe(document.documentElement,{attributes:true,attributeFilter:["style"],subtree:true});
  }catch(e){}

  // The host learns the app is up from `hello` (bridge 2), and an old host from
  // `ready`. Both, because a package outlives the Desktop build hosting it.
  // Only fire once the wasm canvas is listening — earlier and the host splash
  // lifts onto a blank/boot frame for ~1s (ADR-127).
  function hello(){
    if(saidHello)return;
    saidHello=true;
    dropLoading();
    post({channel:"acowork",type:"hello",bridge:2,app:APP});
    post({channel:"acowork",type:"ready"});
  }

  // Anything the app throws reaches the host's log: without it a user's "it
  // hangs" is a repro hunt with no evidence.
  window.addEventListener("error",function(e){
    post({channel:"acowork",type:"error",message:String((e&&e.message)||"script error")});
  });
  window.addEventListener("unhandledrejection",function(e){
    post({channel:"acowork",type:"error",message:String((e&&e.reason)||"unhandled rejection")});
  });

  // Craft "Download" / Help / doc links call egui `open_url` → eframe
  // `window.open` (or FigCraft in-place `location.set_href`). Inside a Tauri
  // webview those are denied or would navigate the iframe away. Hand off
  // external http(s)/mailto to the Desktop host (`shell.open`). Same-origin
  // URLs stay local (DeckCraft presenter popup, in-app hashes).
  function isExternalUrl(u){
    u=String(u||"");
    if(/^mailto:/i.test(u))return true;
    if(!/^https?:\/\//i.test(u))return false;
    try{
      var a=document.createElement("a");
      a.href=u;
      return a.origin!==location.origin;
    }catch(e){return true;}
  }
  function handOffUrl(u){
    if(!PAGE||!isExternalUrl(u))return false;
    post({channel:"acowork",type:"openUrl",url:String(u)});
    return true;
  }
  var nativeOpen=window.open;
  window.open=function(url,target,features){
    if(handOffUrl(url)){
      // eframe treats a null return as failure; stub is enough.
      return {closed:false,close:function(){},focus:function(){}};
    }
    return nativeOpen?nativeOpen.call(window,url,target,features):null;
  };
  // FigCraft prototype "Open link" in-place uses location.set_href — without
  // this the iframe navigates off the app (or fails) instead of the OS browser.
  try{
    var loc=window.location;
    var nativeAssign=loc.assign.bind(loc);
    var nativeReplace=loc.replace.bind(loc);
    loc.assign=function(u){if(handOffUrl(u))return;return nativeAssign(u);};
    loc.replace=function(u){if(handOffUrl(u))return;return nativeReplace(u);};
    var hrefDesc=Object.getOwnPropertyDescriptor(Location.prototype,"href")
      ||Object.getOwnPropertyDescriptor(loc,"href");
    if(hrefDesc&&hrefDesc.set){
      Object.defineProperty(loc,"href",{
        configurable:true,
        enumerable:true,
        get:hrefDesc.get?hrefDesc.get.bind(loc):function(){return String(loc);},
        set:function(u){if(handOffUrl(u))return;hrefDesc.set.call(loc,u);}
      });
    }
  }catch(e){}

  // The app's own light/dark command, over its page API.
  function themeCommand(dark){__THEME__}

  function applyTheme(){
    if(lastDark===null)return;
    document.documentElement.style.colorScheme=lastDark?"dark":"light";
    if(applied===lastDark){stopTimer();return;}
    var c=themeCommand(lastDark),a=api();
    if(!c){applied=lastDark;stopTimer();return;}
    try{
      if(a&&typeof a.execute==="function"){a.execute(c[0],c[1]);applied=lastDark;}
      else if(a&&typeof a.command==="function"){a.command(c[0],JSON.stringify(c[1]));applied=lastDark;}
    }catch(e){}
    if(applied===lastDark)stopTimer();
  }
  function startTheme(){applyTheme();if(applied===null&&!themeTimer)themeTimer=setInterval(applyTheme,200);}

  // The host's interface language, mapped onto the app's own command. The table
  // and the command are the app's business, the waiting for its page API to
  // exist is the bridge's — same split as the theme above.
  var lastLang=null,langApplied=null,langTimer=null;
  function langCommand(tag){__LANG__}
  function stopLang(){if(langTimer){clearInterval(langTimer);langTimer=null;}}

  function applyLang(){
    if(lastLang===null)return;
    if(langApplied===lastLang){stopLang();return;}
    var c=null,a=api();
    // The table is the app's own code and a broken one is a build bug, not something to
    // retry: say nothing and stop, so a throwing mapping cannot have the bridge polling
    // the host with an error every tick.
    try{c=langCommand(lastLang);}catch(e){langApplied=lastLang;stopLang();return;}
    if(!c){langApplied=lastLang;stopLang();return;}
    try{
      if(a&&typeof a.execute==="function"){a.execute(c[0],c[1]);langApplied=lastLang;}
      else if(a&&typeof a.command==="function"){a.command(c[0],JSON.stringify(c[1]));langApplied=lastLang;}
    }catch(e){}
    if(langApplied===lastLang)stopLang();
  }
  function startLang(){applyLang();if(langApplied===null&&!langTimer)langTimer=setInterval(applyLang,200);}

  // The font stack lives in the app's wasm memory, so every frame reload starts
  // without it. Faces are fetched from this app's own origin and kept in the
  // page's own store, so a reopen of the same document re-adds them locally
  // instead of moving the bytes again.
  var FONT_STORE="acowork-fonts",fontDbPromise=null;

  function fontStore(mode,run){
    if(!fontDbPromise){
      if(typeof indexedDB==="undefined")return Promise.reject(new Error("no indexedDB"));
      fontDbPromise=new Promise(function(res,rej){
        try{
          var r=indexedDB.open(FONT_STORE,1);
          r.onupgradeneeded=function(){try{r.result.createObjectStore("fonts");}catch(e){}}
          r.onsuccess=function(){res(r.result);}
          r.onerror=function(){rej(r.error);}
        }catch(e){rej(e);}
      });
    }
    return fontDbPromise.then(function(db){
      return new Promise(function(res,rej){
        var tx=db.transaction("fonts",mode),req=run(tx.objectStore("fonts"));
        tx.oncomplete=function(){res(req&&req.result);}
        tx.onerror=tx.onabort=function(){rej(tx.error||new Error("font store failed"));}
      });
    });
  }

  function addFont(f){
    var a=api();
    if(!a||typeof a.execute!=="function"||!f||!f.data)return Promise.resolve(false);
    return Promise.resolve(a.execute("font.add",{data:f.data,name:f.name||"font"}))
      .then(function(){return true;},function(){return false;});
  }

  function remember(f){
    try{
      fontStore("readwrite",function(s){
        return s.put({family:f.family||f.name,name:f.name||"font",data:f.data},f.family||f.name||"font");
      }).catch(function(){});
    }catch(e){}
  }

  // A document names its typefaces and carries no glyphs (a PDF does, which is
  // why PdfCraft reads fine), so a deck in 宋体 draws tofu unless the app has the
  // face. The app reports what its document needs (`font.missing`) and this
  // same origin serves the machine's own copy at `/fonts/<family>` — the copy
  // the user already owns, never shipped in the package. The host is not
  // involved at all.
  function missingNames(r){
    var list=(r&&r.missing)||[],out=[];
    for(var i=0;i<list.length;i++){
      var v=list[i];
      var name=(typeof v==="string")?v:(v&&v.font)||"";
      if(name)out.push(name);
    }
    return out;
  }

  // `/fonts/<family>` of the app, wherever this page is mounted: ACowork serves the app under
  // `/api/apps/<id>/ui/` and proxies `/api/apps/<id>/fonts/*` to it, so a bare `/fonts` would
  // hit the Gateway root and 404. Opened directly, the base is empty.
  function fontUrl(family){
    var at=(location.pathname||"").indexOf("/ui/");
    var base=at>=0?(location.pathname||"").slice(0,at):"";
    return base+"/fonts/"+encodeURIComponent(family);
  }

  // A face that could not be fetched still draws tofu; HTTP 404 is expected for
  // faces this machine lacks — stay quiet on the host bar (console only). Real
  // transport / font.add failures still notify once.
  var fontFails={};
  function fontFail(family,why,noisy){
    if(fontFails[family])return;
    fontFails[family]=1;
    try{console.warn("[acowork fonts]",family,why);}catch(e){}
    if(noisy)post({channel:"acowork",type:"notify",message:"font "+family+": "+why});
  }

  // One in-flight fetch per family: 微软雅黑 + Microsoft YaHei both hit the same TTC.
  var fontLoads={};
  // ponytail: the whole file goes over as base64 and the app parses it on its own wasm thread,
  // so a document that really names 宋体 still stalls once (63.8 MB TTC on macOS, ~1.3 GB peak).
  // Only a document that needs it pays that now. Upgrade: have `/fonts/<family>` serve a subset
  // built from the document's text, or move the parse off the page thread.
  function fetchAndAdd(family){
    var url=fontUrl(family);
    return fetch(url).then(function(r){
      if(!r.ok){
        fontFail(family,url+" -> HTTP "+r.status,r.status!==404);
        return false;
      }
      return r.text().then(function(b64){
        var f={family:family,name:family,data:b64};
        return addFont(f).then(function(ok){
          if(ok)remember(f);else fontFail(family,"font.add refused "+family,true);
          return ok;
        });
      });
    }).catch(function(e){fontFail(family,url+" -> "+String(e&&e.message||e),true);return false;});
  }

  // One family: the local copy first (a page reload keeps nothing in wasm, so
  // the bytes are re-added here), then this app's own `/fonts/<family>`.
  function loadFamily(family){
    if(fontLoads[family])return fontLoads[family];
    var job=fontStore("readonly",function(s){return s.get(family);}).catch(function(){return null;})
      .then(function(row){
        if(row&&row.data){
          return addFont(row).then(function(ok){return ok?true:fetchAndAdd(family);});
        }
        return fetchAndAdd(family);
      })
      .then(function(ok){delete fontLoads[family];return ok;},function(e){delete fontLoads[family];throw e;});
    fontLoads[family]=job;
    return job;
  }

  // Parallel — serial 404 waits were a large share of cold-open time.
  function loadMissing(a,want){
    return Promise.all(want.map(function(family){return loadFamily(family);})).then(function(results){
      var loaded=0;
      for(var i=0;i<results.length;i++)if(results[i])loaded++;
      return loaded;
    });
  }

  // The fonts of the document just handed over. `done` always runs: a face this
  // machine does not have must never hold the document hostage. Each family is
  // attempted at most once (a 404 is final) so missing designer faces cannot
  // burn the whole settle window.
  function settleFonts(a,done){
    if(!a||typeof a.execute!=="function")return done();
    var deadline=Date.now()+2500,quiet=0,QUIET_POLLS=3,tried={};
    function poll(){
      if(Date.now()>deadline)return done();
      Promise.resolve().then(function(){return a.execute("font.missing",{});})
        .then(function(r){
          // An app that says `ready:false` has not parsed the document yet, so
          // its empty list is "nothing to say", not "no fonts needed". An app
          // without the flag gets the benefit of the doubt after a second look.
          var undecided=(r&&r.ready===false)||(r&&r.ready===undefined&&!missingNames(r).length&&++quiet<QUIET_POLLS);
          if(undecided)return setTimeout(poll,80);
          var want=missingNames(r).filter(function(f){return !tried[f];});
          if(!want.length)return done();
          quiet=0;
          for(var i=0;i<want.length;i++)tried[want[i]]=1;
          return loadMissing(a,want).then(function(loaded){
            // A successful add can clear aliases from `font.missing` — look again.
            if(loaded)return setTimeout(poll,0);
            return done();
          });
        })
        .catch(function(){done();}); // an app without `font.missing`
    }
    setTimeout(poll,80);
  }

  // Every canvas the app draws on: `data-host="page"` turns on the app's own
  // host bridge on that element, and the app reads it once at startup, so it is
  // set on any canvas as soon as one appears.
  function canvases(){
    var out=[],list;
    try{list=document.getElementsByTagName("canvas");}catch(e){return out;}
    for(var i=0;i<list.length;i++){
      if(!list[i].hasAttribute("data-host"))list[i].setAttribute("data-host","page");
      out.push(list[i]);
    }
    return out;
  }

  // Listen on each canvas once. `<app>:ready` is the app's "host bridge is
  // listening" signal and it does not bubble, so it is attached per canvas.
  function watch(){
    var list=canvases();
    for(var i=0;i<list.length;i++){
      var el=list[i];
      if(el.hasAttribute(TAGGED))continue;
      el.setAttribute(TAGGED,"1");
      el.addEventListener(APP+":ready",function(){appReady=true;flush();hello();});
      el.addEventListener(APP+":save",function(e){
        var d=e.detail||{};
        // The app hands save bytes over as a transferred ArrayBuffer; the host writes a
        // Uint8Array (an ArrayBuffer has no `.length`, so base64 of it is empty — the file
        // lands on disk empty and reopens as "not a file this app can read").
        var b=d.bytes;
        var bytes=b?(b instanceof Uint8Array?b:new Uint8Array(b)):b;
        post({channel:"acowork",type:"saveFile",name:d.name||"",saveAs:!!d.saveAs,bytes:bytes,id:d.id});
      });
      // Craft host protocol: `wordcraft:dirty` / `gridcraft:dirty` / … when
      // unsaved edits appear or clear. Forward so the shell can guard quit.
      el.addEventListener(APP+":dirty",function(e){
        var d=e.detail||{};
        post({channel:"acowork",type:"dirty",dirty:!!d.dirty});
      });
      el.addEventListener(APP+":failed",function(e){
        post({channel:"acowork",type:"notify",message:String((e.detail||{}).error||"the app reported a failure")});
      });
      captureDownloads();
      startTheme();
      startLang();
    }
  }

__CAPTURE__

  // The app's own file chooser, answered by the host instead.
  //
  // A wasm app raises it two ways and both end on the same foreign card: with no
  // transient user activation rfd never clicks its input at all — it shows an
  // "Ok / Cancel" box around a bare `<input type=file>` — and with activation the
  // click goes to a panel the shell never sees. The host asks the OS instead: a
  // native dialog needs no activation. Only once the host says it serves
  // `openRequest`, because an older host answers nothing and the app would have
  // lost a picker that used to work.
  var PICK_MS=300000,hostCanOpen=false,pick=null,pickSeq=0,answered={},answeredCount=0;
  var inputClick=window.HTMLInputElement?window.HTMLInputElement.prototype.click:null;
  function markAnswered(id){
    if(answeredCount>16){answered={};answeredCount=0;}
    answered[id]=true;answeredCount++;
  }

  function endPick(){
    if(!pick)return;
    clearTimeout(pick.timer);
    var input=pick.input;
    pick=null;
    // The app's pick stays outstanding until its input closes, and a pending one
    // blocks every later pick, so close it even though the file never came.
    try{input.dispatchEvent(new Event("cancel"));}catch(e){}
  }

  // The answer goes back *through the input that asked*: the app built it, the app
  // reads `input.files` and routes the contents to whoever was waiting (File >
  // Open, an image import, a template). Handing the bytes to a fixed entry instead
  // would answer every dialog with the wrong one, so this page never decides what
  // a pick was for.
  function fillPick(d){
    var p=pick;
    pick=null;
    if(!p)return;
    clearTimeout(p.timer);
    markAnswered(p.id);
    var input=p.input,name=d.name||"document",bytes=d.bytes;
    if(!(bytes instanceof Uint8Array))bytes=new Uint8Array(bytes||[]);
    var ok=false;
    try{
      var dt=new DataTransfer();
      dt.items.add(new File([bytes],name));
      input.files=dt.files;
      ok=input.files.length===1&&input.files[0].name===name;
    }catch(e){ok=false;}
    if(!ok){
      // A build that will not accept an outside file says so and closes its own
      // dialog: a silent drop would leave the app waiting for a pick nobody answers.
      try{input.dispatchEvent(new Event("cancel"));}catch(e){}
      post({channel:"acowork",type:"openFailed",id:p.id,error:"this app build cannot take a host-picked file"});
      return;
    }
    // The app settles its pick on a `change` from the input, and a hidden one has
    // to be focusable for the read to land.
    try{input.focus();}catch(e){}
    input.dispatchEvent(new Event("change"));
    post({channel:"acowork",type:"opened",id:p.id});
  }

  function beginPick(input){
    if(pick&&pick.input===input)return;   // the same dialog, seen from both entrances
    if(pick)endPick();
    var id="host-"+(++pickSeq);
    pick={id:id,input:input,timer:setTimeout(endPick,PICK_MS)};
    post({channel:"acowork",type:"openRequest",id:id,accept:input.accept||""});
  }

  // rfd's no-activation fallback: the card is in the page and nothing was ever
  // clicked, so the patch below cannot fire. Take the card down the moment one
  // appears — the app keeps waiting on its own input either way.
  function takeover(){
    if(!hostCanOpen||pick)return;
    var input=document.getElementById("rfd-input");
    if(!input||input.type!=="file"||input.multiple)return;
    var ov=document.getElementById("rfd-overlay");
    if(!ov||ov.className.indexOf("hidden")>=0)return;
    ov.className="hidden";
    beginPick(input);
  }

  if(inputClick){
    window.HTMLInputElement.prototype.click=function(){
      // A multi-select pick is not the host's to answer: it serves one file.
      if(this.type!=="file"||!hostCanOpen||this.multiple)return inputClick.call(this);
      var ov=document.getElementById("rfd-overlay");
      if(ov)ov.className="hidden";
      beginPick(this);
    };
  }

  function fire(kind,detail){
    var list=canvases();
    for(var i=0;i<list.length;i++){
      try{list[i].dispatchEvent(new CustomEvent(APP+":"+kind,{detail:detail||{}}));}catch(e){}
    }
  }

  // A workspace file reaches the app as bytes: through its page API when that
  // takes bytes (VectorCraft), else as its host bridge's open message. Delivery
  // is reported back (`opened` / `openFailed`) so the host never sits on a
  // loader waiting for something that already went wrong.
  function deliver(d){
    var b=d.bytes;
    if(!b)return;
    var bytes=(b instanceof Uint8Array)?b:new Uint8Array(b);
    var name=d.name||"document";
    var path=d.path||name;
    pending={name:name,path:path,bytes:bytes,id:d.id,key:name+":"+bytes.length,tries:0};
    attempt(pending);
  }

  function dispatchOpen(p){
    var list=canvases();
    for(var i=0;i<list.length;i++){
      try{list[i].dispatchEvent(new CustomEvent(APP+":open",{detail:{name:p.name,bytes:p.bytes}}));}catch(e){}
    }
  }

  function attempt(p){
    if(!p||pending!==p)return;
    var a=api();
    if(a&&typeof a.openFile==="function"){
      try{
        a.openFile(p.name,p.bytes);
        // Ack the host immediately — waiting on multi‑MB system TTCs (微软雅黑)
        // held the splash for seconds. Faces still load in the background; text
        // redraws once they arrive (font.add refreshes missing_fonts).
        finish(p);
        settleFonts(a,function(){});
        return;
      }catch(e){}
    }
    watch();
    if(!appReady&&p.tries<3){retry(p);return;}  // its host bridge has not announced itself yet
    // Sent anyway past the third try: an app that is up but missed the signal
    // still opens the document, and one that is not says `openFailed`.
    dispatchOpen(p);
    finish(p);
    settleFonts(a,function(){});
  }

  function finish(p){
    if(!p)return;
    if(pending===p)pending=null;
    if(opened===p.key)return;
    opened=p.key;
    post({channel:"acowork",type:"opened",id:p.id,name:p.name});
    // Subscribe after the first successful open so Agent MCP edits fan out here.
    startLive(p.path||p.name);
    // No font is loaded here on a guess. A family reaches the app only when the document
    // reports it missing (`settleFonts` below). A machine face is one whole file: 宋体 is
    // 63.8 MB on macOS, 85 MB once base64'd into the page, and the app decodes and parses it
    // on its own wasm thread — peak ~1.3 GB and a multi-second freeze that even a blank new
    // document paid, because the guess ran on every delivery.
  }

  function liveUrl(relPath){
    var base=String(location.pathname||"").replace(/\/ui(\/.*)?$/,"/live");
    if(base.indexOf("/live")<0)base="/live";
    return base+"?path="+encodeURIComponent(relPath);
  }

  function stopLive(){
    if(liveEs){try{liveEs.close();}catch(e){}liveEs=null;}
    livePath=null;
  }

  function startLive(relPath){
    if(!relPath)return;
    if(livePath===relPath&&liveEs)return;
    stopLive();
    livePath=relPath;
    try{
      liveEs=new EventSource(liveUrl(relPath));
      liveEs.onmessage=function(ev){
        var d=null;
        try{d=JSON.parse(ev.data);}catch(e){return;}
        if(!d||d.type!=="snapshot")return;
        if(typeof d.rev==="number"&&d.rev<=liveRev)return;
        liveRev=typeof d.rev==="number"?d.rev:liveRev;
        var b64=d.bytesBase64;
        if(!b64)return;
        var bin;
        try{
          var s=atob(b64),u=new Uint8Array(s.length);
          for(var i=0;i<s.length;i++)u[i]=s.charCodeAt(i);
          bin=u;
        }catch(e){return;}
        // Re-open without resetting the live subscription path.
        var name=d.name||relPath.split("/").pop()||"document";
        var a=api();
        if(a&&typeof a.openFile==="function"){
          try{a.openFile(name,bin);settleFonts(a,function(){});return;}catch(e){}
        }
        dispatchOpen({name:name,bytes:bin});
      };
      liveEs.onerror=function(){
        // Browser will retry EventSource; keep livePath so we do not stack.
      };
    }catch(e){
      post({channel:"acowork",type:"notify",message:"live subscribe failed: "+String(e&&e.message||e)});
    }
  }

  function retry(p){
    if(!p||pending!==p)return;
    p.tries++;
    if(p.tries>=MAX_TRIES){
      pending=null;
      post({channel:"acowork",type:"openFailed",id:p.id,error:"the app did not start in time, so the document was not handed over"});
      return;
    }
    setTimeout(function(){attempt(p);},1000);
  }

  // A document that arrives before the app is up waits here; the first canvas
  // flushes it.
  function flush(){if(pending)attempt(pending);}

  try{
    observed=new MutationObserver(function(){dropLoading();watch();takeover();});
    observed.observe(document.documentElement,{childList:true,subtree:true});
  }catch(e){}
  watch();

  window.addEventListener("message",function(e){
    var d=e.data;
    if(!d||d.channel!=="acowork")return;
    if(d.type==="theme"){lastDark=(d.theme==="dark");applied=null;startTheme();}
    // A repeat of the same tag is dropped: the host re-sends its language on every
    // chrome change, and re-applying it would undo a language the user picked in
    // the app's own options.
    else if(d.type==="locale"){if(d.locale&&d.locale!==lastLang){lastLang=d.locale;langApplied=null;startLang();}}
    else if(d.type==="caps"){
      hostCanOpen=(d.features||[]).indexOf("openRequest")>=0;
      if(hostCanOpen)takeover();
    }
    else if(d.type==="openCancelled"){if(!d.id||(pick&&pick.id===d.id))endPick();}
    else if(d.type==="openFile"){
      var id=(d.id===undefined||d.id===null)?null:d.id;
      if(pick&&id!==null&&pick.id===id){fillPick(d);return;}
      // An answer this page already gave is not a second document to open.
      if(id!==null&&answered[id])return;
      deliver(d);
    }
    else if(d.type==="saved")fire("saved",{id:d.id});
    else if(d.type==="saveFailed")fire("failed",{error:d.error||"save failed",id:d.id});
  });

  // Safety net: never leave the host splash forever if an app never signals.
  // Do not hello on TrunkApplicationStarted — that is still before the UI paints.
  setTimeout(function(){hello();},25000);
})();
</script>