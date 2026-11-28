# Radio tapes

[Radio](radio.md) › Menu › **Record** works like a cassette deck: everything the radio plays is
captured, and each song is kept as its own file, named from what the
station sends (RadioText Plus, or its radio text). The radio keeps
playing as before; OK still mutes (the tape goes on). The top line shows
a red dot and the tape counter, the line under the station the song
being taped. Leaving the app, the screen going off and locking do not
stop the tape; playing music, the Recorder or the USB drive stops it,
keeping what is finished.

![Taping](../shots/tape_song_dark_latin.png)

* Each song's start and end are found in the quiet gap around the point
  the station announced it; without a gap (a crossfade, a DJ talking
  over the end) the cut fades over a second.
* **One copy of each song**: a song your library has already (from an
  album or an earlier tape), or one taped earlier in this tape, is not
  saved again ("Already in library"). A complete copy replaces a copy
  that missed its start or end.
* A song the tape began in the middle of is not kept (Partial songs off).
  Pause drops the song it ends in. Jingles (under 45 s), adverts and talk
  are not songs.
* Stations without song names: the tape cuts at quiet gaps and names the
  pieces by station and time.
* A tape is a folder, `/Recordings/Radio/2026-11-28 STATION (FM 101.90)`,
  with `01 Artist - Title.flac`, … and `Tape.m3u8`; in Music it is an
  album of the artist "Radio mixtapes". On a C90 the deck "turns the
  tape" after 45 minutes ("Side B") and stops when both sides are full.

![The tape in Music](../shots/tape_album_dark_latin.png)

## Recording settings

Radio › Menu › **Recording settings…** (also in [Settings](settings.md) ›
Radio):
**Format** (WAV, WAV ADPCM, FLAC), **Quality** (16, 44.1, 48 kHz stereo),
**Automatic gain** (off: broadcasts are levelled already), **Keep** (Songs
only, or Everything: talk too), **Partial songs**, **Tape length** (C60,
C90, C120, Unlimited), **Buffer** (2–60 minutes of radio kept on the card
to place the cuts; songs longer than it are kept in parts), **Split
search** (how far around the station's announcement a gap is looked for).

## What has been tested

Taping has been tested on the computer (synthetic programmes with gaps,
crossfades, talk and jingles; a scripted station in the simulator) but
not yet on the player (user check 42 in
[USER-CHECKS.md](../USER-CHECKS.md)).
