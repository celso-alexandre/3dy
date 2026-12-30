import os
import re
import sys
from urllib.parse import urlsplit

import gi

gi.require_version('Gdk', '3.0')
gi.require_version('Gtk', '3.0')
gi.require_version('WebKit2', '4.1')
from gi.repository import Gdk, GLib, Gtk, WebKit2 as W

HOME = os.environ['PROFILE']
FOLDER = os.environ['DOWNLOADS']
MODEL = re.compile(r'\.(3mf|stl|obj)$', re.I)
EARLY="""(()=>{const Own=window.IntersectionObserver;if(Own){const far=()=>Math.round(innerHeight*2.5);
const grow=m=>{const p=(m||'0px').trim().split(/\\s+/);const [t,r,b,l]=[p[0],p[1]??p[0],p[2]??p[0],p[3]??p[1]??p[0]];const more=x=>/px$/.test(x)?Math.max(parseFloat(x),far())+'px':x;return [more(t),r,more(b),l].join(' ')};
const wide=r=>!r||r===document||r.clientHeight>innerHeight*0.6;
window.IntersectionObserver=class extends Own{constructor(call,options={}){let o=options;try{if(wide(options.root))o={...options,rootMargin:grow(options.rootMargin)}}catch{}super(call,o)}}}
const eager=e=>{if(e.loading==='lazy')e.loading='eager'};
new MutationObserver(all=>{for(const m of all){if(m.type==='attributes')eager(m.target);else for(const n of m.addedNodes)if(n.nodeType===1){if(n.tagName==='IMG')eager(n);else n.querySelectorAll('img[loading=lazy]').forEach(eager)}}}).observe(document,{childList:true,subtree:true,attributes:true,attributeFilter:['loading']})})()"""
ASK="(()=>{for(const e of [document.body,document.documentElement]){const c=e&&getComputedStyle(e).backgroundColor;if(c&&!/, 0\\)$/.test(c))return c}return ''})()"
COPIED = "(()=>{const e=document.activeElement;return e&&e.type!=='password'&&e.selectionStart!=null?e.value.slice(e.selectionStart,e.selectionEnd):String(getSelection())})()"

os.makedirs(HOME, mode=0o700, exist_ok=True)
os.chmod(HOME, 0o700)
context = W.WebContext.new_with_website_data_manager(W.WebsiteDataManager(base_data_directory=HOME, base_cache_directory=os.path.join(HOME, 'cache')))
context.get_cookie_manager().set_persistent_storage(os.path.join(HOME, 'cookies.sqlite'), W.CookiePersistentStorage.SQLITE)
tabs = {}
front = None


def say(*words):
    print('\t'.join(re.sub(r'[\t\n\r]', ' ', str(word)) for word in words), flush=True)


def tell(tab):
    if tab in tabs:
        view = tabs[tab][-1][1]
        say('at', tab, int(view.can_go_back()), int(view.can_go_forward()), len(tabs[tab]), view.get_uri() or '', view.get_title() or '')


def add(tab, view):
    window = Gtk.Window(title='tab %d' % tab, decorated=False)
    window.add(view)
    tabs.setdefault(tab, []).append((window, view))
    color(view)
    view.connect('decide-policy', policy)
    view.connect('context-menu', lambda *_: True)
    view.connect('create', lambda view, _: create(tab, view))
    for signal in ('load-changed', 'notify::title', 'notify::uri'):
        view.connect(signal, lambda *_: tell(tab))
    view.get_back_forward_list().connect('changed', lambda *_: tell(tab))
    return window


def color(view):
    def found(view, result):
        try:
            text = view.evaluate_javascript_finish(result).to_string()
        except GLib.Error:
            return
        shade = Gdk.RGBA()
        if shade.parse(text) and shade.alpha > 0.99:
            view.set_background_color(shade)

    def ask(*_):
        view.evaluate_javascript(ASK, -1, None, None, None, found)

    view.connect('load-changed', ask)
    view.connect('notify::title', ask)


def policy(_, decision, kind):
    if kind in (W.PolicyDecisionType.NAVIGATION_ACTION, W.PolicyDecisionType.NEW_WINDOW_ACTION):
        address = decision.get_navigation_action().get_request().get_uri()
        scheme = urlsplit(address).scheme.lower()
        if scheme in ('bambustudio', 'bambustudioopen'):
            say('link', address)
        elif scheme in ('http', 'https', 'about', 'data', 'blob'):
            return False
        decision.ignore()
        return True
    if kind == W.PolicyDecisionType.RESPONSE and not decision.is_mime_type_supported():
        decision.download()
        return True
    return False


def create(tab, opener):
    view = W.WebView.new_with_related_view(opener)
    view.set_settings(opener.get_settings())
    window = add(tab, view)

    def ready(*_):
        if front == tab:
            window.show_all()
            view.grab_focus()
        tell(tab)

    view.connect('ready-to-show', ready)
    view.connect('close', lambda *_: close(tab, view))
    return view


def close(tab, view):
    for index, (window, known) in enumerate(tabs.get(tab, [])):
        if known is view and index:
            tabs[tab].pop(index)
            window.destroy()
            tell(tab)
            return


def free(name):
    base,end=os.path.splitext(re.sub(r'[/\\\x00-\x1f]','_',os.path.basename(name)).lstrip('.') or 'modelo');k=0
    while True:
        path=os.path.join(FOLDER,base+(' (%d)'%k if k else '')+end)
        if not os.path.exists(path):return path
        k+=1


def download(_, item):
    def decide(item, name):
        item.set_destination('file://' + GLib.uri_escape_string(free(name), '/', False))
        say('coming', os.path.basename(name))
        return True

    def finished(item):
        if item.get_destination():
            path = GLib.filename_from_uri(item.get_destination())[0]
            say('file' if MODEL.search(path) else 'other', path)

    item.connect('decide-destination', decide)
    item.connect('finished', finished)
    item.connect('failed', lambda _, error: say('failed', error.message))


def show(tab):
    global front
    front = tab
    for known, windows in tabs.items():
        for window, _ in windows:
            window.show_all() if known == tab else window.hide()
    if tab in tabs:
        tabs[tab][-1][1].grab_focus()
        tell(tab)


def open_new(tab, address):
    view = W.WebView.new_with_context(context)
    view.get_settings().set_hardware_acceleration_policy(W.HardwareAccelerationPolicy.ALWAYS)
    view.get_user_content_manager().add_script(W.UserScript.new(EARLY, W.UserContentInjectedFrames.TOP_FRAME, W.UserScriptInjectionTime.START, None, None))
    add(tab, view)
    view.load_uri(address)
    show(tab)


def copy(view, cuts):
    def found(view, result):
        try:
            text = view.evaluate_javascript_finish(result).to_string()
        except GLib.Error:
            text = ''
        if text:
            say('copied', text.replace('\n', '\u2028'))
        if cuts:
            view.execute_editing_command('Cut')

    view.evaluate_javascript(COPIED, -1, None, None, None, found)


def command(line):
    number, _, rest = line.partition(' ')
    word, _, words = rest.partition(' ')
    tab = int(number)
    if word == 'new':
        return open_new(tab, words)
    if word == 'show':
        return show(tab)
    if word == 'sleep':
        return show(None)
    if tab not in tabs:
        return
    view = tabs[tab][-1][1]
    if word == 'close':
        for window, _ in tabs.pop(tab):
            window.destroy()
    elif word == 'zoom':
        for _, known in tabs[tab]:
            known.set_zoom_level(float(words))
    elif word == 'back':
        view.go_back() if view.can_go_back() else close(tab, view)
    elif word == 'forward':
        view.go_forward()
    elif word == 'reload':
        view.reload()
    elif word == 'text':
        view.get_input_method_context().emit('committed', words.replace('\u2028', '\n'))
        say('typed')
    elif word in ('Copy', 'Cut'):
        copy(view, word == 'Cut')
    elif word in ('SelectAll', 'Undo', 'Redo'):
        view.execute_editing_command(word)


kept = b''


def commands(*_):
    global kept
    got = os.read(0, 65536)
    if not got:
        Gtk.main_quit()
        return False
    *lines, kept = (kept + got).split(b'\n')
    for line in lines:
        command(line.decode('utf-8', 'replace'))
    return True


context.connect('download-started', download)
GLib.io_add_watch(0, GLib.IO_IN | GLib.IO_HUP, commands)
Gtk.main()
