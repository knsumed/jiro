The rules of tabi's ad blocker
==============================

easylist.txt     EasyList: blocks adverts and hides ad boxes.
                 https://easylist.to/easylist/easylist.txt
                 Version 202612170919 (in the file's header).
easyprivacy.txt  EasyPrivacy: blocks trackers (analytics, beacons, pixels).
                 https://easylist.to/easylist/easyprivacy.txt
                 Version 202612170923 (in the file's header).

Both were fetched from easylist.to on 17 December 2026 and are shipped
unchanged, as data. tabi reads them when it starts (the rules tabi does
not support are skipped; see tabi/src/blocker.rs).

Licence
-------

These two files are not part of jiro's code and keep their own licence.
They come from the EasyList project, The EasyList authors
(https://easylist.to/). In the project's words, its files are "dual
licensed under the GNU General Public License version 3 of the License,
or (at your option) any later version, and Creative Commons
Attribution-ShareAlike 3.0 Unported, or (at your option) any later
version", unless otherwise noted. That is: GPL-3.0-or-later or
CC BY-SA 3.0-or-later, unless otherwise noted.

Licence page: https://easylist.to/pages/licence.html

tabi itself, the program that reads these rules, is written from scratch
for jiro and is under jiro's MIT licence (see LICENSE at the top of the
source tree). Using the lists as data does not change either licence.

To update the lists, fetch the two addresses above again into this folder
and change the versions and the date here.
