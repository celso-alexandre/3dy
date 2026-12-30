import gi,os,re,sys
from urllib.parse import urlsplit
gi.require_version('Gtk','3.0');gi.require_version('WebKit2','4.1')
from gi.repository import Gtk,GLib,WebKit2 as W
HOME=os.environ['PROFILE']
os.makedirs(HOME,mode=0o700,exist_ok=True);os.chmod(HOME,0o700)
c=W.WebContext.new_with_website_data_manager(W.WebsiteDataManager(base_data_directory=HOME,base_cache_directory=os.path.join(HOME,'cache')))
c.get_cookie_manager().set_persistent_storage(os.path.join(HOME,'cookies.sqlite'),W.CookiePersistentStorage.SQLITE)
w=Gtk.Window(decorated=False);v=W.WebView.new_with_context(c)
v.get_settings().set_hardware_acceleration_policy(W.HardwareAccelerationPolicy.ALWAYS)
EARLY="""(()=>{const Own=window.IntersectionObserver;if(Own){const far=()=>Math.round(innerHeight*2.5);
const grow=m=>{const p=(m||'0px').trim().split(/\\s+/);const [t,r,b,l]=[p[0],p[1]??p[0],p[2]??p[0],p[3]??p[1]??p[0]];const more=x=>/px$/.test(x)?Math.max(parseFloat(x),far())+'px':x;return [more(t),r,more(b),l].join(' ')};
const wide=r=>!r||r===document||r.clientHeight>innerHeight*0.6;
window.IntersectionObserver=class extends Own{constructor(call,options={}){let o=options;try{if(wide(options.root))o={...options,rootMargin:grow(options.rootMargin)}}catch{}super(call,o)}}}
const eager=e=>{if(e.loading==='lazy')e.loading='eager'};
new MutationObserver(all=>{for(const m of all){if(m.type==='attributes')eager(m.target);else for(const n of m.addedNodes)if(n.nodeType===1){if(n.tagName==='IMG')eager(n);else n.querySelectorAll('img[loading=lazy]').forEach(eager)}}}).observe(document,{childList:true,subtree:true,attributes:true,attributeFilter:['loading']})})()"""
if True:
    v.get_user_content_manager().add_script(W.UserScript.new(EARLY,W.UserContentInjectedFrames.TOP_FRAME,W.UserScriptInjectionTime.START,None,None))
    from gi.repository import Gdk
    def color(v,r):
        try:
            t=v.evaluate_javascript_finish(r).to_string();c=Gdk.RGBA()
            if c.parse(t) and c.alpha>0.99:v.set_background_color(c)
        except GLib.Error:pass
    ASK="(()=>{for(const e of [document.body,document.documentElement]){const c=e&&getComputedStyle(e).backgroundColor;if(c&&!/, 0\\)$/.test(c))return c}return ''})()"
    def ask():
        v.evaluate_javascript(ASK,-1,None,None,None,color);return True
    v.connect('load-changed',lambda *_:ask() and None);GLib.timeout_add(2000,ask)
FOLDER=os.environ['DOWNLOADS']
MODEL=re.compile(r'\.(3mf|stl|obj)$',re.I)
views=[(w,v)]
def say(*words):print('\t'.join(re.sub(r'[\t\n\r]',' ',str(x)) for x in words),flush=True)
def tell(*_):
    n=views[-1][1];say('at',int(n.can_go_back()),int(n.can_go_forward()),len(views),n.get_uri() or '',n.get_title() or '',n.get_property('is-loading'))
def policy(n,d,kind):
    if kind in(W.PolicyDecisionType.NAVIGATION_ACTION,W.PolicyDecisionType.NEW_WINDOW_ACTION):
        u=d.get_navigation_action().get_request().get_uri();scheme=urlsplit(u).scheme.lower()
        if scheme in('bambustudio','bambustudioopen'):say('link',u);d.ignore();return True
        if scheme not in('http','https','about','data','blob'):d.ignore();return True
    elif kind==W.PolicyDecisionType.RESPONSE and not d.is_mime_type_supported():d.download();return True
    return False
def create(n,action):
    new=W.WebView.new_with_related_view(n);new.set_settings(n.get_settings());p=Gtk.Window(decorated=False);p.add(new);views.append((p,new));wire(new)
    new.connect('ready-to-show',lambda *_:(p.show_all(),new.grab_focus(),tell()))
    new.connect('close',lambda *_:close(new));return new
def close(n):
    for i,(p,x) in enumerate(views):
        if x is n and i:views.pop(i);p.destroy();tell();return
def wire(n):
    n.connect('context-menu',lambda *_:True)
    n.connect('decide-policy',policy);n.connect('create',create)
    for signal in('load-changed','notify::title','notify::uri'):n.connect(signal,tell)
    n.get_back_forward_list().connect('changed',tell)
def free(name):
    base,end=os.path.splitext(re.sub(r'[/\\\x00-\x1f]','_',os.path.basename(name)).lstrip('.') or 'modelo');k=0
    while True:
        path=os.path.join(FOLDER,base+(' (%d)'%k if k else '')+end)
        if not os.path.exists(path):return path
        k+=1
def download(_,d):
    d.connect('decide-destination',lambda d,name:(d.set_destination('file://'+GLib.uri_escape_string(free(name),'/',False)),say('coming',os.path.basename(name)),True)[2])
    def done(d):
        path=GLib.filename_from_uri(d.get_destination())[0]
        say('file' if MODEL.search(path) else 'other',path)
    d.connect('finished',lambda d:done(d) if d.get_destination() else None);d.connect('failed',lambda d,e:say('failed',e.message))
c.connect('download-started',download);wire(v)
w.add(v);w.show_all();v.load_uri(sys.argv[1]);v.grab_focus()
rest=b''
def commands(f,cond):
    global rest
    got=os.read(0,65536)
    if not got:Gtk.main_quit();return False
    *lines,rest=(rest+got).split(b'\n')
    for line in lines:command(line.decode('utf-8','replace'))
    return True
def command(line):
    k,_,x=line.rstrip('\n').partition(' ')
    top=views[-1][1]
    if k=='quit':Gtk.main_quit()
    elif k=='hide':[p.hide() for p,_ in views]
    elif k=='show':[p.show() for p,_ in views]
    elif k=='zoom':[n.set_zoom_level(float(x)) for _,n in views]
    elif k=='back':top.go_back() if top.can_go_back() else close(top)
    elif k=='forward':top.go_forward()
    elif k=='reload':top.reload()
    elif k=='open':
        while len(views)>1:close(views[-1][1])
        v.load_uri(x)
    elif k=='text':top.get_input_method_context().emit('committed',x.replace('\u2028','\n'));say('typed')
    elif k in('Copy','Cut'):
        def copied(n,r):
            try:t=n.evaluate_javascript_finish(r).to_string()
            except GLib.Error:t=''
            if t:say('copied',t.replace('\n','\u2028'))
            if k=='Cut':n.execute_editing_command('Cut')
        top.evaluate_javascript("(()=>{const e=document.activeElement;return e&&e.type!=='password'&&e.selectionStart!=null?e.value.slice(e.selectionStart,e.selectionEnd):String(getSelection())})()",-1,None,None,None,copied)
    elif k in('SelectAll','Undo','Redo'):top.execute_editing_command(k)
GLib.io_add_watch(0,GLib.IO_IN|GLib.IO_HUP,commands);Gtk.main()
