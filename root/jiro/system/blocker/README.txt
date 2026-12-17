The rules of tabi's ad blocker
==============================

easylist.txt     EasyList: blocks adverts and hides ad boxes.
                 https://easylist.to/easylist/easylist.txt
                 Version 202612170919 (in the file's header).
easyprivacy.txt  EasyPrivacy: blocks trackers (analytics, beacons, pixels).
                 https://easylist.to/easylist/easyprivacy.txt
                 Version 202612170923 (in the file's header).
ublock-*.txt     uBlock Origin's lists (the blocker Firefox recommends):
                 filters, privacy, badware, quick-fixes and unbreak, from
                 https://ublockorigin.github.io/uAssets/filters/ with each
                 "!#include" replaced by the file it names. Fetched on
                 17 December 2026 by tools/fetch-blocker.py (run it again
                 to update them).

Both were fetched from easylist.to on 17 December 2026 and are shipped
unchanged, as data. tabi reads them when it starts (the rules tabi does
not support are skipped; see tabi/src/blocker.rs).

Licence
-------

These files are not part of jiro's code and keep their own licence.
They come from the EasyList project, The EasyList authors
(https://easylist.to/). In the project's words, its files are "dual
licensed under the GNU General Public License version 3 of the License,
or (at your option) any later version, and Creative Commons
Attribution-ShareAlike 3.0 Unported, or (at your option) any later
version", unless otherwise noted. That is: GPL-3.0-or-later or
CC BY-SA 3.0-or-later, unless otherwise noted.

Licence page: https://easylist.to/pages/licence.html

The ublock-*.txt files come from the uAssets project of uBlock Origin
(Raymond Hill and contributors, https://github.com/uBlockOrigin/uAssets)
and are under the GNU General Public License version 3:
https://github.com/uBlockOrigin/uAssets/blob/master/LICENSE

tabi itself, the program that reads these rules, is written from scratch
for jiro and is under jiro's MIT licence (see LICENSE at the top of the
source tree). Using the lists as data does not change either licence.

To update the lists, fetch the EasyList addresses above again into this
folder, run tools/fetch-blocker.py, and change the versions and the dates
here.
