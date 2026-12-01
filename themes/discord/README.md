# Discord (theme)

Night Chat's layout (the server bar, the space list with the self panel, the conversation as a bar) in Discord's dark
colours with its blurple accent `#5865F2`, the green call button and Discord's reds.

This theme contains no Discord files. Discord's gg sans font and icons are not in this repository, in the theme or in
Webox. The [Discord Assets Importer](../../plugins/discord-assets) plugin downloads them from Discord's public web client
onto your own computer, into the theme's user-assets folder. Without them the theme uses Webox's own font and icons.

## Use it

1. **Settings > Themes > Available themes**: install **Discord**, then click **Use**.
2. **Settings > Plugins > Available**: install **Discord Assets Importer** and switch it on.
3. Open its **Settings** and click **Import Discord assets**. The theme picks up the font and icons as soon as the import
   finishes; its card on **Settings > Themes** shows how many were found.

**Remove imported assets** on the plugin's page deletes the files again.

## How it works

The manifest names Night Chat's layout (`"layout": "webox:night-chat"`, so it follows Webox's changes to it). It copies
Night Chat's dark roles, density and presence dots, and adds Discord's colours. With `"userAssets": true` it names the
font and icons as `user:` files, for example `"microphone-regular": "user:icons/microphone.svg"`. Webox reads those from
`<config>/themes-user/dev.webox.themes.discord/`. A missing file is skipped, and Webox's own font or icon stays (Webox's
docs/plugins.md, "User assets").
