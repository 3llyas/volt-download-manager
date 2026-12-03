'use strict';
const { contextBridge, ipcRenderer } = require('electron');

const call = async (name, ...args) => {
  const r = await ipcRenderer.invoke(name, ...args);
  if (!r.ok) throw new Error(r.error);
  return r.value;
};

const EVENTS = ['updates', 'added', 'removed', 'settings', 'queue', 'prompt-add', 'prompt-batch', 'prompt-video', 'video-tools', 'theme', 'update'];

contextBridge.exposeInMainWorld('strata', {
  list: () => call('list'),
  settings: () => call('settings'),
  setSettings: (patch) => call('set-settings', patch),
  inspect: (opts) => call('inspect', opts),
  add: (opts) => call('add', opts),
  start: (ids) => call('start', ids),
  pause: (ids) => call('pause', ids),
  pauseAll: () => call('pause-all'),
  remove: (ids, opts) => call('remove', ids, opts),
  removeCompleted: () => call('remove-completed'),
  update: (id, patch) => call('update', id, patch),
  rename: (id, name) => call('rename', id, name),
  refreshAddress: (id, url) => call('refresh-address', id, url),
  redownload: (id) => call('redownload', id),
  setQueued: (ids, q) => call('set-queued', ids, q),
  startQueue: () => call('start-queue'),
  stopQueue: () => call('stop-queue'),
  queueState: () => call('queue-state'),
  openFile: (id) => call('open-file', id),
  openFolder: (id) => call('open-folder', id),
  chooseFolder: (def) => call('choose-folder', def),
  diskInfo: (dir) => call('disk-info', dir),
  videoTools: (fresh) => call('video-tools', fresh),
  videoInstall: (which) => call('video-install', which),
  videoInfo: (url, cookieToken) => call('video-info', url, cookieToken),
  addVideo: (opts) => call('video-add', opts),
  addVideoPlaylist: (opts) => call('video-add-playlist', opts),
  showProgress: (id) => call('show-progress', id),
  showMain: () => call('show-main'),
  clipboard: () => call('clipboard'),
  copy: (text) => call('copy', text),
  openExternal: (url) => call('open-external', url),
  openExtensionFolder: () => call('open-extension-folder'),
  info: () => call('info'),
  updateState: () => call('update-state'),
  checkUpdate: () => call('update-check'),
  installUpdate: () => call('update-install'),
  win: (action) => ipcRenderer.send('win', action),
  setTitle: (t) => ipcRenderer.send('set-title', t),
  fitHeight: (px) => ipcRenderer.send('fit-height', px),
  on: (event, cb) => {
    if (!EVENTS.includes(event)) return () => {};
    const fn = (_e, payload) => cb(payload);
    ipcRenderer.on(event, fn);
    return () => ipcRenderer.removeListener(event, fn);
  },
});
