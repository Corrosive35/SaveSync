import { invoke } from '@tauri-apps/api/core';

export interface InviteDone {
  serverName: string;
}

export interface InvitePreview {
  isLink: boolean;
  server: string | null;
}

export const inviteApi = {
  takePending: () => invoke<string | null>('take_pending_invite'),
  preview: (text: string) => invoke<InvitePreview>('preview_invitation', { text }),
  accept: (text: string, deviceName: string | null, replaceServer: boolean) =>
    invoke<InviteDone>('accept_invitation', { text, deviceName, replaceServer }),
};

export const CODE_LENGTH = 10;

export function isLink(text: string): boolean {
  return text.includes('://');
}

export function looksComplete(text: string): boolean {
  if (isLink(text)) return text.trim().length > 20;
  return text.replace(/[^0-9A-Za-z]/g, '').length === CODE_LENGTH;
}

export const ti = {
  haveInvitation: "J'ai une invitation",
  title: 'Relier avec une invitation',
  intro:
    "Dans l'interface web du serveur, « Inviter un appareil » donne un code et un lien. Ils ne servent qu'une fois.",
  field: "Code ou lien d'invitation",
  placeholder: '7K3QD-M9XAB',
  help: 'Tapez le code si le serveur est sur le même réseau que cet appareil, sinon collez le lien.',
  received: (server: string | null) =>
    server
      ? `Lien d'invitation reçu pour le serveur ${server}. Reliez cet appareil seulement si vous venez de le demander.`
      : "Lien d'invitation reçu. Reliez cet appareil seulement si vous venez de le demander.",
  replaces: (server: string) =>
    `Cet appareil est déjà relié à ${server}. L'invitation le reliera au serveur qui l'a créée ; rien n'est supprimé.`,
  replaceTitle: (server: string) => `Quitter ${server} pour le serveur de l'invitation ?`,
  replaceBody: (server: string) =>
    `Les nouvelles sauvegardes de cet appareil iront au serveur qui a créé l'invitation. ${server} garde les versions déjà envoyées.`,
  replaceConfirm: 'Changer de serveur',
  link: 'Relier cet appareil',
  linking: 'Recherche du serveur…',
  deviceNameIs: 'Cet appareil apparaîtra sous le nom',
  deviceNameLabel: "Nom de l'appareil",
  renameDevice: 'Changer le nom',
  keepName: 'Garder ce nom',
  linked: (server: string) => `Cet appareil est relié à ${server}.`,
};
