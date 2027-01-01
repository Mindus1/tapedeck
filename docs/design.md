[← README](../README.md)

# Design system

Tapedeck's UI is a tool people leave open for hours next to their streams. The chrome stays quiet so the recordings, their thumbnails and their state stand out. The values live in code: tokens in [`web/app/globals.css`](../web/app/globals.css), shared pieces in [`web/app/_components/ui.tsx`](../web/app/_components/ui.tsx), icons in [`icons.tsx`](../web/app/_components/icons.tsx). This page says what each one is for and why the rules are what they are.

A new pattern goes into `ui.tsx` and onto this page. A page never writes a shared piece's classes out again.

## Tokens

### Color

Every color is a token, set once for both themes with `light-dark()`. The always-dark player and theater mode declare the tokens again, so the same classes give the dark values there.

| Token | Use |
|---|---|
| `bg`, `surface`, `raised` | Page background; cards, dialogs, menus; controls and boxes inside a card |
| `border`, `border-strong` | Hairlines; a hovered control's border |
| `fg`, `fg-2`, `muted` | Text: primary, secondary, and hints, meta and placeholders |
| `control` | Shapes that carry a state: a toggle that's off, the ring around the picked segment, a dropdown's arrow, a status dot that's off |
| `image-edge` | A picture's edge against the surface around it (`imageEdge`): black in the light theme, white in the dark one, at 10 % |
| `accent`, `accent-hover`, `accent-soft`, `accent-text` | The one accent: primary buttons, selection, focus, links. Violet unless picked under Settings › Appearance: `_lib/accent.ts` derives all four from the pick, moving its lightness until the contrast rules hold, and they're set on `<html>` |
| `live` | A running recording |
| `ok`, `warn`, `danger` (+ `-soft`) | Outcomes, in text and in the soft boxes behind it |
| `twitch`, `youtube`, `kick` | Platform marks only. An extension's mark has the color it brings, moved in lightness until it is readable (`inBothThemes`), or `muted`; a service without a mark has the plug in `muted`. Where dozens stand together (the calendar's month) all marks are gray: `PlatformIcon` with `muted` |

Text keeps 4.5:1 on the surfaces it's used on, and shapes that carry a state keep 3:1, in both themes. [`web/tests/unit/contrast.test.ts`](../web/tests/unit/contrast.test.ts) checks the token pairs, so a changed color can't slip below.

### Elevation

Two shadows, nothing else:

- `shadow-sm` on a control's moving part (a toggle's knob, the selected segment).
- `shadow-pop` on what floats over the page without a backdrop: menus, tooltips, toasts, the save bar. Use it as the class only; it resolves the theme on the element, which `var(--shadow-pop)` wouldn't.

A dialog has no shadow: its backdrop sets it apart.

### Radius

| Radius | Role |
|---|---|
| `rounded` (4 px) | Key caps, legend swatches |
| `rounded-md` (6 px) | Chips, badges, small thumbnails in rows |
| `rounded-lg` (8 px) | Controls, list rows, menu items, insets |
| `rounded-xl` (12 px) | Floating panels, bars, boxes inside a card, recording cards |
| `rounded-2xl` (16 px) | Cards, page-level panels, dialogs, the player |
| `rounded-full` | Avatars, dots, toggles, progress bars |

Nested shapes stay concentric: the inner radius is the outer radius minus the padding between them. A menu (`rounded-xl`, `p-1`) holds `rounded-lg` items (12 − 4 = 8); a badge 10 px into a card's 16 px corner is `rounded-md` (16 − 10 = 6). Once the padding is as large as the outer radius, the inner shape keeps its role's radius.

### Type

Geist for everything, Geist Mono only for code-like text: paths, URLs, file-name templates, commands and ffmpeg arguments, IDs, logs. Times, durations, sizes, counts and key names are words and numbers, so they use Geist. Every digit is tabular (set on `body`), so numbers don't jitter as they change and line up in columns without monospace.

Two weights: 400, and 500 for titles, labels and buttons. No size below 11 px.

### Motion

One easing (`ease-out`, set as the default of every transition in `globals.css`) and two durations: 150 ms for feedback (Tailwind's default transition), 200 ms for something entering. A button, or a link that looks like one, shrinks to 96 % while it is pressed.

| Utility | What it does | Used for |
|---|---|---|
| `animate-pop` | fades in from 97 % | Dialogs, through `globals.css` |
| `animate-rise` | fades in, rising 8 px | Toasts, the save bar |
| `animate-fade` | fades in | Menus and popovers, backdrops, `<details>` content, content that replaces its skeleton |
| `animate-wait` | waits 200 ms, then fades in | The frame of a skeleton |
| `animate-skeleton` | waits 200 ms, fades in, then breathes | Skeleton blocks |

An arrow that shows something is open turns in 150 ms, both ways, on every dropdown and disclosure alike. Only color, opacity and transform animate; width, height and position snap. Otherwise closing is instant. A menu only fades: it is clicked the moment it opens, so its box must not move. `prefers-reduced-motion` turns all of it off (`globals.css`), and a smooth scroll checks it too.

## Icons

Drawn by hand in `icons.tsx` through `Icon`: a 24-unit grid, 1.75 stroke, round caps and joins, `currentColor`. A solid icon is the same outline filled, so play, pause and the outlined icons sit together in one row. The logo, the four platform marks and those that extensions bring are the only other shapes. Other sites have no brand: their mark is a globe drawn through `Icon`, in `text-muted`.

| Size | Where |
|---|---|
| `size-4` (default) | Buttons, rows, fields, chips over a thumbnail |
| `size-3.5` | Inside `text-xs` controls and chips, inline in `text-xs` text |
| `size-5` | The player's control bar, the mobile tab bar |

Two exceptions are drawn larger: the player's center play button and the placeholder in an empty thumbnail.

One icon has one meaning: the gear is Settings, the clock is waiting (queued, paused), `ShrinkIcon` is a transcoded copy. An icon-only control has an `aria-label`; an icon that means something on its own (a star on a thumbnail) has a text alternative.

## Shared pieces

From `ui.tsx`:

| Piece | Use |
|---|---|
| `button.primary`, `.secondary`, `.danger`, `.small`, `.smallDanger` | Text buttons, with or without a leading icon. `aria-pressed` turns `secondary` and `small` into a toggle (accent border and tint). `danger` is a dialog's destructive answer |
| `button.secondaryIcon`, `.smallIcon`, `.icon` | Icon-only buttons: square, as tall as a secondary or small button beside them, or unframed |
| `ActionButton`, `SubmitButton`, `ConfirmButton`, `Menu` | Run an action (`SubmitButton`: the one its form's `useSubmit` runs) and show it running (see Loading). A confirm step can carry a short note (`confirm`) on what the action brings with it, and waits for its answer as long as the button has the focus. Where every row of a list has the same button, its `aria-label` adds the row's name ("Rename: First goal"; `ConfirmButton` takes it as `of`). A disabled menu item says why in a muted line under it (its `title`), once for neighbors with the same reason; it can still be focused, so the keyboard and screen readers get the reason too |
| `field`, `Select`, `SearchField`, `checkbox`, `Toggle`, `Segmented` | Form controls. `Select` is the native select with the dropdown arrow; its width goes in `className`. The picked segment has a `control` ring: its fill alone is too close to the track's |
| `radioKeys` | The arrow keys of radio buttons that aren't a `Segmented` (the transcription engines, as cards) |
| `NumberWithUnit` | A number field with what it counts after it, a word or a `Select` of units, always the same width |
| `Filter`, `MultiFilter`, `ServiceFilter`, `ResetFilters` | A list's filters: one value (a small `Select`), or several (a popover of checkboxes with All and None); `ServiceFilter` is the services one, each with its mark. `ResetFilters` follows them, shown only while they leave something out. More of them than a phone has room for go into a `FilterBar`, which folds them there behind a button that counts the active ones. It has the row under the page's title and buttons to itself and `ResetFilters` the right end of the list's first heading, so nothing moves as filters come and go |
| `summary`, `disclosureArrow` | A disclosure (`<details className="group">`): its arrow points right and turns down while it's open. `Select` and `MultiFilter` draw a dropdown's arrow, which points down and turns up while the list is open |
| `Card`, `Section`, `PageTitle`, `Row`, `Label` | Page structure. `PageTitle` names the browser's tab too; a page without one does it with `useTitle`. A `Row` goes by its card's width, not the screen's (`Card` is a container): label and control stand side by side from `@xl`, and a control's own width is written the same way (`@xl:w-56`). So do the rows of the channel list, the jobs and the settings' overview. A `Row`'s label is its control's name, its hint the description |
| `flash` | What the settings search outlines for a moment: `Row` has it, anything else with an `id` in the search's list adds it |
| `Stat` | A number that sums something up, in a `<dl>`: its label, the number, and optionally a line under it that puts it in proportion |
| `panel` | A card's frame, for lists and cards that aren't a `Card` |
| `rows` | The hairlines between a list's rows |
| `inset` | A box inside a card: a form that opens in place, help, the log |
| `floating` | Menus and tooltips; anchored ones add `menu` |
| `Bar` | What rises at the foot of a page while something waits on the user: the settings' unsaved changes, recordings or channels picked. The toasts stand above it |
| `SelectBox`, `SelectionBar`, `useSelection` (selection.tsx) | Picking several items to act on all (admins): a checkbox per item (on a picture, `onPicture`: a chip with a faint check, filled with the accent once ticked), shown on hover or focus, while something is picked and where there is no hover; Shift picks a range, Escape lets go. The bar says how many, offers what fits at least one and says how many it did and left out. On a phone its actions scroll sideways in one row |
| `Dialog` | Every modal dialog, which adds its own width, padding and margin. Escape, Cancel and a click on the backdrop close it; a press that starts or ends inside it doesn't. One holding changed input (`dirty`) asks "Discard your changes?" before a backdrop click drops it. It focuses what is marked `data-autofocus` (a player, so Space plays) instead of its first button. One without a Cancel has `DialogClose` in its header's corner |
| `useUnsaved`, `UnsavedNote`, `useLeave` (unsaved.tsx) | A form with a Save button of its own. `useUnsaved` has the app ask before its edits are lost, whichever way the page is left; `UnsavedNote` stands beside Save while there are any and takes them back. Code that navigates by itself goes through `useLeave`; links need nothing |
| Toasts (`act` and `toast` from `useActions`, actions.tsx) | What an action has to say once it is done: a message goes by itself (not from under the pointer or the focus), an error stays until it is closed, and the same words again replace the ones before. While a dialog is open they go into it, since nothing outside it can be reached |
| `link`, `ExternalLink` | Text links, underlined inside a paragraph, where the color alone wouldn't tell them from the words around them; one opening another site shows the external icon |
| `CopyButton` | Copies a text (a link, a snippet) and says "Copied" on itself for a moment; a refusal goes to its `onError`. In a list its `of` names the row, as for `ConfirmButton` |
| `Avatar`, `ChannelLink`, `ServiceIcons` | A channel: its picture (with its service's mark in the corner unless it is on Twitch), its name as a link to its page, and the marks of its service and its simulcast twins (`size-3.5`, each named for screen readers and in a tooltip). Where `ServiceIcons` sits next to the name or on the same card, the avatar goes without its mark |
| `badge`, `overlay`, `statusStyle`, `LiveBadge` | Chips; `overlay` for chips over a picture or video, 20 px tall. What a chip explains in a tooltip stands in words on the page it is about (`EntryNotes` on a recording's), as a phone shows no tooltips |
| `caption` | Small headings over a group |
| `marked` | The words a search found, in the text it found them in (`<mark>`): Ctrl K's results, a chat's search |
| `imageEdge` | The outline of a picture that stands on its own (an avatar, a thumbnail in a row), so a dark frame doesn't run into a dark surface. A card's thumbnail has the card's border |
| `reveal` | A control that belongs to one item of a list (a card's checkbox, a highlight's clip button): shown on hover or focus within the item's `group`, and always where there is no hover |
| `touch` | A control smaller than a fingertip takes taps on an unseen 44 px around it on a touch screen. The small and icon buttons, `Dismiss` and `SelectBox` have it |
| `Kbd` | A key to press (`onAccent` inside a primary button) |
| `Progress`, `ProgressText` | How far something is; it glides between values. `ProgressText` puts it after a line of small text saying what runs ("Deleting 12 of 48") |
| `Share` | A magnitude beside its name and number (a channel's share of the Library's size), as a neutral bar |
| `StatusDot`, `LiveDot`, `UnsavedDot` | A state as a dot, with a `label` where no text says what it is (an extension's update, at Settings in the navigation); `LiveDot pulse` only for what is recording right now. `UnsavedDot` marks edits that aren't saved: at their settings section, at Settings in the navigation while any wait, and in `UnsavedNote` |
| `Notice`, `Dismiss` | Inline messages (ok, warn, danger) and their close button. A server's text in it shows translated (`serverText`) |
| `cardGrid` (entry.tsx) | Every grid of cards, video or channel: as many columns as fit, so a card is as wide on one page as on the next |
| `RecordingCard`, `EntryThumbnail`, `videoCard` (entry.tsx) | The video card, the same wherever a recording shows as one (see below) |
| `Skeleton`, `RowsSkeleton`, `CardsSkeleton` (entry.tsx), `Spinner` | Loading |

## The video card

A recording looks the same on Now, in the Library and on a channel's page. Its thumbnail (`EntryThumbnail`) carries, 6 px into the card's 12 px corners so the chips' 6 px corners are concentric with them:

- top left: the state (Processing, Failed, Reconnecting, a private show …), or LIVE while it records; otherwise the icon chips (No longer available online, Transcoded, Archived, Watched), which move aside for the selection checkbox
- top right: the star
- bottom right: the length
- along the bottom edge: how far you watched, until it counts as watched

Below it: the title (two lines at most), then channel · date · quality · size, its service's mark in the top right corner, and the "⋯" menu in the bottom right one, below the mark. A page leaves out only what it says already: the channel on its own page, and the service too unless the channel has simulcast twins; the day under a heading that is that day. A running recording's card opens it live; its menu has From the start, Open channel, Star, Skip the missed parts while it fetches them, Stop, and Stop and remove schedule. The Now page shows a single running recording as one wide card, the same thumbnail beside its details and buttons, the service's mark beside its menu.

A clip or bookmark on the Clips and bookmarks page is the same card with the frame at its moment: top left what it is, bottom right a clip's length or a bookmark's place in the video. Below it: its name (or what it is and where), the recording's title in one line, then channel · date, with the service's mark in the corner. It has no menu: renaming, sharing and deleting are on the recording's page.

## A shared video

The share page is outside the app and has the watch page's player and panels. A link's list of videos is its navigation: from `3xl` (120rem) on it is where the app has its sidebar, as wide and as tall, with the name at its top. That is the first width at which it takes nothing from the player beside it. In a narrower window it is right under the player, before the panels.

## The seek bar

Inside the bar, a chapter boundary is a dark line (`black/70`) and a gap a 3 px mark (or its length) in `ok`, `warn` or `danger`. A bookmark is an `accent` tick edged in the boundaries' `black/70` and taller than the bar, so it shows over the played part too and isn't taken for a boundary; within 6 px of it, the tooltip adds its note under the time.

Above the bar, the chat's activity is a row of `fg/15` columns, with a highlight's in `accent`. A share link that has the highlights without the chat shows only those, all of one height: the link doesn't tell how busy the chat was.

In a player narrower than 640 px (a phone's, or a tablet's beside the sidebar) the buttons take the whole row under the bar, so the time is a chip above it on the left. The sleep timer, while it is on, is one on the right, up to 720 px.

## Rules

**Shared pieces first.** A copied class string drifts from the original with the next change to either; an import can't.

**Monospace only where needed.** Mono says "this is code, type it exactly". On a timestamp it says nothing and costs width; tabular digits keep the alignment.

**Consistent icons.** One grid, one stroke, three sizes and one meaning per icon, so a row of mixed icons reads as one set.

**No embellishments.** No gradients (the player's scrim aside), glows, blur, hover rings, or shadows beyond the two above, and nothing loops unless something is live. A border, shadow or color has to mean something; a recording's thumbnail is the colorful part.

**Concentric corners.** Inner radius = outer radius − padding, so nested shapes look like they belong together.

**Contrast.** Text is never dimmed with opacity, since it falls below 4.5:1 on some surface. Disabled is `opacity-50`, once, on `fg` text, never stacked on a muted color.

**Text wraps evenly.** Headings balance their lines and paragraphs keep their last line from holding a single word (`globals.css`); a hint that isn't a paragraph takes `text-pretty`.

**Align by eye.** Center what looks centered, not its box. The play triangle sits right of its box's middle; a leading icon's side of a button has 2 px less padding, as its glyph is inset; an icon beside the first line of a text block sits on that line, not on the block's middle. Every such nudge has a comment saying what it corrects.

**Loading.** Whatever waits for data shows a skeleton in the shape of what comes, never a blank area, an empty box or an empty-state text that flashes. Skeletons appear only after 200 ms, so a quick answer shows nothing in between, and the content fades in once in their place. A reload for a changed filter keeps the old content, dimmed. A control shows its action running: `ActionButton` and its relatives ignore every further press (`aria-disabled`, as `disabled` would take the focus from them) and, after 150 ms, put a spinner over the label, which stays in place so the button keeps its width and name.

**Motion as feedback.** Motion shows what changed: a menu opened, a button took the press, a progress bar moved. Nothing moves for its own sake.

**The focus is never lost or hidden.** A control that goes away with what it did hands the keyboard's focus to what is nearest (`_lib/keep-focus.ts`, for every page); code that knows a better place focuses it. What sticks to the page's edges is in the scroll padding (`globals.css`), so Tab stops clear of it.

**What changes is said.** A result that comes without the focus going to it is in a `role="status"`, an error in a `role="alert"`. A status that comes and goes keeps its element in the page and changes the text. What streams by (the chat, the log) isn't announced.

**High contrast.** Windows' contrast themes drop every fill, so a state that is a fill, or a shape without text, gets a system color in the `forced-colors` block of `globals.css`. Its selectors go by ARIA states and the fills' tokens: a new control that sets its state in ARIA is covered.

## Charts

The Statistics page draws its charts in HTML and CSS from the tokens, without a chart library. They follow the same rules as the rest:

- **One color, where it leads.** The chart a page is about (the columns, the week grid) is drawn in `accent`. Names, values and axes are text in the text tokens, never in a mark's color.
- **Columns** stand on a hairline baseline, at most 24 px wide with the leftover as air, their tops rounded (`rounded-t`), on a value axis in round steps (`ticks` in `_lib/stats.ts`). The column under the pointer gets a `raised` band and a tooltip (`Tip`) with its numbers.
- **A magnitude beside a name** (a channel's share, a category's time) is a `Share` bar in the neutral `control`: its number says it, and it leaves the accent to the chart.
- **The week grid** shows more recorded time as more of the accent, in four steps from `raised`, with a legend and a sentence naming the busiest hour.
- **Nothing is said by the picture alone:** every column and every cell of the grid has its numbers as text for screen readers (the grid is a table to them) and in its tooltip or title, and the page states the totals in words.

## Checking a change

After a UI change, look at the whole page at 1920×1080 and on a phone, in light and dark, with the loading state (delay `/api/**` with Playwright's `page.route`).
