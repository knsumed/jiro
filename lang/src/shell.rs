//! jsh and what the text console says. The commands keep their names.

use crate::Row;

/// What `help` shows.
pub const HELP: Row = [
    "commands:
  help                 this list
  ls [path]            names in a folder (folders end with /)
  cat <file>           show a file
  cd [path]            change folder (no path: /arcane/home)
  where                show the current folder
  run <program>        run a program and wait (Ctrl+C or Ctrl+Alt+C stops it)
  go <program>         start a program and keep typing while it runs
  tasks                programs running now
  stop <task|service>  stop a program (its number in tasks) or a service
  services             services and what they are doing
  start <service>      start a service (files in /arcane/system/services)
  write <file> <text>  make the file hold this line
  add <file> <text>    add a line at the end of the file
  make <folder>        make a folder
  delete <path>        delete a file or an empty folder
  move <from> <to>     move or rename (into <to> if it is a folder; between
                       a stick and the disk, copied, then deleted)
  copy <from> <to>     copy a file, or a folder and all it holds
  rename <path> <name> give a new name, in the same folder
  echo <text>          show text; echo <text> > <file> writes it (>> adds)
  touch <file>         make an empty file, if there is none
  search <text> [file] the lines holding the text (-i any case, -v the others,
                       -n numbered, -c how many)
  first [-n N] [file]  the first lines (10 when not said)
  last [-n N] [file]   the last lines
  count [file]         lines, words and bytes (-l -w -c)
  sort [file]          the lines in order (-r last first, -n by number,
                       -u each once, -f any case)
  unique [file]        the lines, each once where it follows itself (-c)
  find [folder] [-name pattern] [-type f|d]  names in a folder and below
  set [NAME=value]     the variables, or set one ($NAME, ${NAME} and %NAME% put
                       it in a line; also export, env, NAME=value)
  unset NAME           take a variable away
  whoami               who is using arcane
  hostname             this computer's name
  date                 the day and the time (time: the time only)
  disk                 disk size and use
  smart                the disks, and what they say of their health
  volume [0-100]       show or set the sound volume
  net                  the network card and addresses (run ping, run get)
  firewall [what]      who can reach us: allow <port>, close <port>, on, off
  print <file>         a text or a picture, to the printer of the settings
  bluetooth            the wireless keyboards and mice (scan, pair, forget...)
  wifi                 the Wi-Fi networks; wifi join <name> [password], on, off,
                       leave, forget <name>, hidden <name> [password]
  battery              the battery, the mains and the temperature
  report               write what this PC is made of, and arcane's messages,
                       on a USB stick, for whoever works on arcane
  suspend              sleep: all goes on when the machine wakes
  notify <title> [text]  show a notification (-u: it stays until clicked)
  clear                clear the screen
  about                about arcane
  jfetch               this arcane at a glance (also neofetch, fastfetch)
  history              commands typed so far
Linux and Windows names work too, with their options:
  pwd cp mv rm mkdir rmdir ps kill df uname    (cp -r, rm -r, rm -f, mkdir -p)
  grep head tail wc uniq more less              (grep -i, head -n 5, wc -l)
  dir type copy xcopy del erase md rd ren cls tasklist taskkill ver findstr
  find sort  (rd /s, findstr /i, find \"text\" file, sort /r)
a | b: what a shows goes to b    a > file, a >> file: written, added    a < file
$? is 0 if the last line went well; ~ is /arcane/home; !! the line before;
cd - goes back
a && b: b if a went well    a || b: b if not    a ; b, a & b: one, then the other
* and ? stand for names: ls *.txt, rm pics/?.jpg, del pics\\*.tmp
\"quotes\" keep spaces in a name; \\ works as / in paths
",
    "commandes :
  help                 cette liste
  ls [chemin]          les noms d’un dossier (les dossiers finissent par /)
  cat <fichier>        afficher un fichier
  cd [chemin]          changer de dossier (sans chemin : /arcane/home)
  where                afficher le dossier courant
  run <programme>      lancer un programme et l’attendre (Ctrl+Alt+C l’arrête)
  go <programme>       lancer un programme et continuer à taper
  tasks                les programmes en marche
  stop <tâche|service> arrêter un programme (numéro dans tasks) ou un service
  services             les services et ce qu’ils font
  start <service>      lancer un service (fichiers : /arcane/system/services)
  write <fichier> <texte>  le fichier ne contient plus que cette ligne
  add <fichier> <texte>    ajouter une ligne à la fin du fichier
  make <dossier>       créer un dossier
  delete <chemin>      supprimer un fichier ou un dossier vide
  move <source> <destination>  déplacer ou renommer (dans la destination si
                       c’est un dossier ; entre une clé et le disque : copié,
                       puis supprimé)
  copy <source> <destination>  copier un fichier, ou un dossier et son contenu
  rename <chemin> <nom>  donner un nouveau nom, dans le même dossier
  echo <texte>         afficher ; echo <texte> > <fichier> l’écrit (>> ajoute)
  touch <fichier>      créer un fichier vide, s’il n’y en a pas
  search <texte> [fichier]  les lignes contenant le texte (-i sans la casse,
                       -v les autres, -n numérotées, -c combien)
  first [-n N] [fichier]  les premières lignes (10 par défaut)
  last [-n N] [fichier]   les dernières lignes
  count [fichier]      lignes, mots et octets (-l -w -c)
  sort [fichier]       les lignes dans l’ordre (-r inversé, -n par nombre,
                       -u chacune une fois, -f sans la casse)
  unique [fichier]     les lignes, une fois chacune quand elles se suivent (-c)
  find [dossier] [-name motif] [-type f|d]  les noms d’un dossier et au-dessous
  set [NOM=valeur]     les variables, ou en définir une ($NOM, ${NOM} et %NOM%
                       la mettent dans la ligne ; aussi export, env)
  unset NOM            retirer une variable
  whoami               qui utilise arcane
  hostname             le nom de cet ordinateur
  date                 le jour et l’heure (time : l’heure seule)
  disk                 la taille et l’occupation du disque
  smart                les disques, et ce qu’ils disent de leur santé
  volume [0-100]       afficher ou régler le volume
  net                  la carte réseau et ses adresses (run ping, run get)
  firewall [quoi]      qui nous joint : allow <port>, close <port>, on, off
  print <fichier>      un texte ou une image, à l’imprimante des réglages
  bluetooth            claviers et souris sans fil (scan, pair, forget...)
  wifi                 le Wi-Fi ; wifi join <nom> [mot de passe], on, off,
                       leave, forget <nom>, hidden <nom> [mot de passe]
  battery              la batterie, le secteur et la température
  report               écrire de quoi ce PC est fait et les messages d’arcane
                       sur une clé USB, pour qui travaille sur arcane
  suspend              mettre en veille : tout reprend au réveil
  notify <titre> [texte]  montrer une notification (-u : jusqu’à un clic)
  clear                effacer l’écran
  about                à propos d’arcane
  jfetch               arcane en un coup d’œil (aussi neofetch, fastfetch)
  history              les commandes déjà tapées
Les noms de Linux et de Windows marchent aussi, avec leurs options :
  pwd cp mv rm mkdir rmdir ps kill df uname    (cp -r, rm -r, rm -f, mkdir -p)
  grep head tail wc uniq more less              (grep -i, head -n 5, wc -l)
  dir type copy xcopy del erase md rd ren cls tasklist taskkill ver findstr
  find sort  (rd /s, findstr /i, find \"texte\" fichier, sort /r)
a | b : ce que montre a va à b    a > fichier, a >> fichier : écrit, ajouté
a < fichier : a lit le fichier
$? vaut 0 si la dernière ligne a réussi ; ~ est /arcane/home ; !! la ligne
précédente ; cd - revient en arrière
a && b : b si a a réussi    a || b : b sinon    a ; b, a & b : à la suite
* et ? remplacent des noms : ls *.txt, rm pics/?.jpg, del pics\\*.tmp
les \"guillemets\" gardent les espaces d’un nom ; \\ vaut / dans les chemins
",
    "órdenes:
  help                 esta lista
  ls [ruta]            los nombres de una carpeta (las carpetas acaban en /)
  cat <archivo>        mostrar un archivo
  cd [ruta]            cambiar de carpeta (sin ruta: /arcane/home)
  where                mostrar la carpeta actual
  run <programa>       ejecutar un programa y esperarlo (Ctrl+Alt+C lo detiene)
  go <programa>        ejecutar un programa y seguir escribiendo
  tasks                los programas en marcha
  stop <tarea|servicio> detener un programa (su número en tasks) o un servicio
  services             los servicios y lo que hacen
  start <servicio>     iniciar un servicio (archivos: /arcane/system/services)
  write <archivo> <texto>  el archivo contiene solo esta línea
  add <archivo> <texto>    añadir una línea al final del archivo
  make <carpeta>       crear una carpeta
  delete <ruta>        borrar un archivo o una carpeta vacía
  move <origen> <destino>  mover o renombrar (dentro del destino si es una
                       carpeta; entre un USB y el disco: copiado y borrado)
  copy <origen> <destino>  copiar un archivo, o una carpeta y su contenido
  rename <ruta> <nombre>   dar otro nombre, en la misma carpeta
  echo <texto>         mostrar; echo <texto> > <archivo> lo escribe (>> añade)
  touch <archivo>      crear un archivo vacío, si no existe
  search <texto> [archivo]  las líneas con el texto (-i sin distinguir
                       mayúsculas, -v las otras, -n numeradas, -c cuántas)
  first [-n N] [archivo]  las primeras líneas (10 si no se dice)
  last [-n N] [archivo]   las últimas líneas
  count [archivo]      líneas, palabras y bytes (-l -w -c)
  sort [archivo]       las líneas en orden (-r al revés, -n por número,
                       -u una vez cada una, -f sin distinguir mayúsculas)
  unique [archivo]     las líneas, una vez cada una cuando se siguen (-c)
  find [carpeta] [-name patrón] [-type f|d]  los nombres de ahí hacia abajo
  set [NOMBRE=valor]   las variables, o definir una ($NOMBRE, ${NOMBRE} y
                       %NOMBRE% la ponen en una línea; también export, env)
  unset NOMBRE         quitar una variable
  whoami               quién usa arcane
  hostname             el nombre de este ordenador
  date                 el día y la hora (time: solo la hora)
  disk                 el tamaño y el uso del disco
  smart                los discos, y lo que dicen de su salud
  volume [0-100]       mostrar o ajustar el volumen
  net                  la tarjeta de red y sus direcciones (run ping, run get)
  firewall [qué]       quién entra: allow <puerto>, close <puerto>, on, off
  print <archivo>      un texto o una imagen, a la impresora de los ajustes
  bluetooth            teclados y ratones sin cable (scan, pair, forget...)
  wifi                 el wifi; wifi join <nombre> [contraseña], on, off,
                       leave, forget <nombre>, hidden <nombre> [contraseña]
  battery              la batería, la corriente y la temperatura
  report               escribir de qué está hecho este PC y los mensajes de
                       arcane en una memoria USB, para quien trabaja en arcane
  suspend              suspender: todo sigue al despertar
  notify <título> [texto]  mostrar una notificación (-u: hasta un clic)
  clear                borrar la pantalla
  about                acerca de arcane
  jfetch               arcane de un vistazo (también neofetch, fastfetch)
  history              las órdenes escritas hasta ahora
Los nombres de Linux y Windows también sirven, con sus opciones:
  pwd cp mv rm mkdir rmdir ps kill df uname    (cp -r, rm -r, rm -f, mkdir -p)
  grep head tail wc uniq more less              (grep -i, head -n 5, wc -l)
  dir type copy xcopy del erase md rd ren cls tasklist taskkill ver findstr
  find sort  (rd /s, findstr /i, find \"texto\" archivo, sort /r)
a | b: lo que muestra a va a b    a > archivo, a >> archivo: escrito, añadido
a < archivo: a lee el archivo
$? es 0 si la última línea fue bien; ~ es /arcane/home; !! la línea anterior;
cd - vuelve atrás
a && b: b si a fue bien    a || b: b si no    a ; b, a & b: uno y luego el otro
* y ? sustituyen nombres: ls *.txt, rm pics/?.jpg, del pics\\*.tmp
las \"comillas\" guardan los espacios de un nombre; \\ vale / en las rutas
",
    "Befehle:
  help                 diese Liste
  ls [Pfad]            Namen in einem Ordner (Ordner enden mit /)
  cat <Datei>          eine Datei anzeigen
  cd [Pfad]            Ordner wechseln (ohne Pfad: /arcane/home)
  where                den aktuellen Ordner anzeigen
  run <Programm>       ein Programm starten und abwarten (Strg+Alt+C stoppt es)
  go <Programm>        ein Programm starten und weitertippen
  tasks                die laufenden Programme
  stop <Aufgabe|Dienst> ein Programm (Nummer aus tasks) oder Dienst stoppen
  services             die Dienste und was sie tun
  start <Dienst>       einen Dienst starten (Dateien: /arcane/system/services)
  write <Datei> <Text> die Datei enthält nur noch diese Zeile
  add <Datei> <Text>   eine Zeile am Ende der Datei anfügen
  make <Ordner>        einen Ordner anlegen
  delete <Pfad>        eine Datei oder einen leeren Ordner löschen
  move <von> <nach>    verschieben oder umbenennen (in das Ziel, wenn es ein
                       Ordner ist; zwischen Stick und Laufwerk: kopiert, dann
                       gelöscht)
  copy <von> <nach>    eine Datei oder einen Ordner mit Inhalt kopieren
  rename <Pfad> <Name> einen neuen Namen geben, im selben Ordner
  echo <Text>          anzeigen; echo <Text> > <Datei> schreibt (>> hängt an)
  touch <Datei>        eine leere Datei anlegen, wenn es keine gibt
  search <Text> [Datei]  die Zeilen mit dem Text (-i ohne Groß/klein, -v die
                       anderen, -n nummeriert, -c wie viele)
  first [-n N] [Datei] die ersten Zeilen (ohne Angabe 10)
  last [-n N] [Datei]  die letzten Zeilen
  count [Datei]        Zeilen, Wörter und Bytes (-l -w -c)
  sort [Datei]         die Zeilen geordnet (-r umgekehrt, -n nach Zahl,
                       -u jede einmal, -f ohne Groß/klein)
  unique [Datei]       gleiche Zeilen hintereinander nur einmal (-c)
  find [Ordner] [-name Muster] [-type f|d]  Namen im Ordner und darunter
  set [NAME=Wert]      die Variablen, oder eine setzen ($NAME, ${NAME} und
                       %NAME% fügen sie ein; auch export, env, NAME=Wert)
  unset NAME           eine Variable entfernen
  whoami               wer arcane benutzt
  hostname             der Name dieses Computers
  date                 Tag und Uhrzeit (time: nur die Uhrzeit)
  disk                 Größe und Belegung des Laufwerks
  smart                die Laufwerke, und was sie über ihren Zustand sagen
  volume [0-100]       die Lautstärke anzeigen oder einstellen
  net                  die Netzwerkkarte und Adressen (run ping, run get)
  firewall [was]       wer uns erreicht: allow <Port>, close <Port>, on, off
  print <Datei>        Text oder Bild, zum Drucker der Einstellungen
  bluetooth            Tastaturen und Mäuse ohne Kabel (scan, pair, forget...)
  wifi                 die WLAN-Netze; wifi join <Name> [Passwort], on, off,
                       leave, forget <Name>, hidden <Name> [Passwort]
  battery              Akku, Netzstrom und Temperatur
  report               schreibt, woraus dieser PC besteht, und arcanes
                       Meldungen auf einen USB-Stick, für arcanes Entwickler
  suspend              Standby: beim Aufwachen geht alles weiter
  notify <Titel> [Text]  eine Mitteilung zeigen (-u: bis zum Klick)
  clear                den Bildschirm leeren
  about                über arcane
  jfetch               arcane auf einen Blick (auch neofetch, fastfetch)
  history              die bisher getippten Befehle
Namen von Linux und Windows gehen auch, mit ihren Optionen:
  pwd cp mv rm mkdir rmdir ps kill df uname    (cp -r, rm -r, rm -f, mkdir -p)
  grep head tail wc uniq more less              (grep -i, head -n 5, wc -l)
  dir type copy xcopy del erase md rd ren cls tasklist taskkill ver findstr
  find sort  (rd /s, findstr /i, find \"Text\" Datei, sort /r)
a | b: was a zeigt, geht an b    a > Datei, a >> Datei: geschrieben, angehängt
a < Datei: a liest die Datei
$? ist 0, wenn die letzte Zeile gut ging; ~ ist /arcane/home; !! die Zeile
davor; cd - geht zurück
a && b: b, wenn a gut ging    a || b: b, wenn nicht    a ; b, a & b: beide
* und ? stehen für Namen: ls *.txt, rm pics/?.jpg, del pics\\*.tmp
\"Anführungszeichen\" halten Leerzeichen im Namen; \\ gilt als / in Pfaden
",
];

pub const ROWS: &[Row] = &[
    ["{}: this file is private", "{} : ce fichier est privé", "{}: este archivo es privado", "{}: diese Datei ist privat"],
    ["usage: {} NAME=value", "usage : {} NOM=valeur", "uso: {} NOMBRE=valor", "Aufruf: {} NAME=Wert"],
    ["{}: a value with spaces goes in quotes (NAME=\"a b\"); a command after NAME=value is not run yet", "{} : une valeur avec des espaces se met entre guillemets (NOM=\"a b\") ; une commande après NOM=valeur n’est pas encore exécutée", "{}: un valor con espacios va entre comillas (NOMBRE=\"a b\"); una orden tras NOMBRE=valor aún no se ejecuta", "{}: ein Wert mit Leerzeichen gehört in Anführungszeichen (NAME=\"a b\"); ein Befehl nach NAME=Wert wird noch nicht ausgeführt"],
    ["{}: bad name: {}", "{} : nom incorrect : {}", "{}: nombre incorrecto: {}", "{}: ungültiger Name: {}"],
    ["{}: a value holds at most 127 characters, none of | & ; < > \\ or quotes", "{} : une valeur contient au plus 127 caractères, sans | & ; < > \\ ni guillemets", "{}: un valor tiene como máximo 127 caracteres, sin | & ; < > \\ ni comillas", "{}: ein Wert hat höchstens 127 Zeichen, ohne | & ; < > \\ und Anführungszeichen"],
    ["{}: too many variables (unset one)", "{} : trop de variables (retirez-en une avec unset)", "{}: demasiadas variables (quite una con unset)", "{}: zu viele Variablen (mit unset eine entfernen)"],
    ["jsh: the line is too long", "jsh : la ligne est trop longue", "jsh: la línea es demasiado larga", "jsh: die Zeile ist zu lang"],
    ["jsh: {} holds a sign the line would read as its own: type it instead", "jsh : {} contient un signe que la ligne prendrait pour elle : tapez-le directement", "jsh: {} contiene un signo que la línea tomaría como suyo: escríbalo directamente", "jsh: {} enthält ein Zeichen, das die Zeile für ihr eigenes hielte: tippen Sie es selbst"],
    ["jsh: a command is missing next to {}", "jsh : il manque une commande à côté de {}", "jsh: falta una orden junto a {}", "jsh: neben {} fehlt ein Befehl"],
    ["jsh: no file after {}", "jsh : pas de fichier après {}", "jsh: no hay archivo después de {}", "jsh: keine Datei nach {}"],
    ["jsh: one > (or >>) and one <, each with one file, after the command", "jsh : un seul > (ou >>) et un seul <, chacun avec un fichier, après la commande", "jsh: un solo > (o >>) y un solo <, cada uno con un archivo, después de la orden", "jsh: ein > (oder >>) und ein <, jeweils mit einer Datei, nach dem Befehl"],
    ["jsh: stopped", "jsh : arrêté", "jsh: detenido", "jsh: gestoppt"],
    ["{}: an arcane program can't read from | or <", "{} : un programme arcane ne peut pas lire depuis | ou <", "{}: un programa de arcane no puede leer de | o <", "{}: ein arcane-Programm kann nicht von | oder < lesen"],
    ["{}: use run: go keeps nothing of what a program shows", "{} : utilisez run : go ne garde rien de ce qu’affiche un programme", "{}: use run: go no guarda nada de lo que muestra un programa", "{}: nehmen Sie run: go behält nichts von dem, was ein Programm anzeigt"],
    ["jsh: more than {} KiB went {}; the rest was left out", "jsh : plus de {} Kio sont passés {} ; le reste a été laissé de côté", "jsh: más de {} KiB pasaron {}; el resto se omitió", "jsh: mehr als {} KiB gingen {}; der Rest wurde weggelassen"],
    ["to the file", "dans le fichier", "al archivo", "in die Datei"],
    ["through \u{7c}", "par \u{7c}", "por \u{7c}", "durch \u{7c}"],
    ["jsh: {} is more than {} KiB", "jsh : {} fait plus de {} Kio", "jsh: {} tiene más de {} KiB", "jsh: {} ist größer als {} KiB"],
    ["jsh: {} is not text", "jsh : {} n’est pas du texte", "jsh: {} no es texto", "jsh: {} ist kein Text"],
    ["{}: too many words", "{} : trop de mots", "{}: demasiadas palabras", "{}: zu viele Wörter"],
    ["{}: quotes go around a whole name", "{} : les guillemets entourent un nom entier", "{}: las comillas rodean un nombre entero", "{}: Anführungszeichen umschließen einen ganzen Namen"],
    ["{}: too many names fit {}", "{} : trop de noms correspondent à {}", "{}: demasiados nombres coinciden con {}", "{}: zu viele Namen passen zu {}"],
    ["usage: {} <program>", "usage : {} <programme>", "uso: {} <programa>", "Aufruf: {} <Programm>"],
    ["{}: arguments too long ({} characters at most)", "{} : arguments trop longs ({} caractères au plus)", "{}: argumentos demasiado largos ({} caracteres como máximo)", "{}: Argumente zu lang (höchstens {} Zeichen)"],
    ["{}: not a program: {}", "{} : pas un programme : {}", "{}: no es un programa: {}", "{}: kein Programm: {}"],
    ["stop: no such task or service: {}", "stop : aucune tâche ni service de ce nom : {}", "stop: no existe esa tarea o servicio: {}", "stop: keine solche Aufgabe, kein solcher Dienst: {}"],
    ["start: no such service: {}", "start : aucun service de ce nom : {}", "start: no existe ese servicio: {}", "start: kein solcher Dienst: {}"],
    ["usage: {} <folder>", "usage : {} <dossier>", "uso: {} <carpeta>", "Aufruf: {} <Ordner>"],
    ["usage: {} <path>", "usage : {} <chemin>", "uso: {} <ruta>", "Aufruf: {} <Pfad>"],
    ["usage: {} <from> <to>", "usage : {} <source> <destination>", "uso: {} <origen> <destino>", "Aufruf: {} <von> <nach>"],
    ["usage: {} <path> <new name>", "usage : {} <chemin> <nouveau nom>", "uso: {} <ruta> <nombre nuevo>", "Aufruf: {} <Pfad> <neuer Name>"],
    ["{}: no variable {}", "{} : pas de variable {}", "{}: no existe la variable {}", "{}: keine Variable {}"],
    ["usage: {} NAME", "usage : {} NOM", "uso: {} NOMBRE", "Aufruf: {} NAME"],
    ["unknown command: {} - type help", "commande inconnue : {} - tapez help", "orden desconocida: {} - escriba help", "unbekannter Befehl: {} - help zeigt alle"],
    ["{}: {} is a program", "{} : {} est un programme", "{}: {} es un programa", "{}: {} ist ein Programm"],
    ["{}: {} is not text", "{} : {} n’est pas du texte", "{}: {} no es texto", "{}: {} ist kein Text"],
    ["{}: line too long", "{} : ligne trop longue", "{}: línea demasiado larga", "{}: Zeile zu lang"],
    ["{}: won't delete {} and all it holds", "{} : refuse de supprimer {} et tout son contenu", "{}: no borrará {} con todo su contenido", "{}: löscht {} mit allem Inhalt nicht"],
    ["{}: {} is a folder (rm -r deletes it and all it holds)", "{} : {} est un dossier (rm -r le supprime avec tout son contenu)", "{}: {} es una carpeta (rm -r la borra con todo su contenido)", "{}: {} ist ein Ordner (rm -r löscht ihn mit allem Inhalt)"],
    ["{}: can't {} a folder into itself", "{} : impossible de {} un dossier dans lui-même", "{}: no se puede {} una carpeta dentro de sí misma", "{}: ein Ordner lässt sich nicht in sich selbst {}"],
    ["{}: {} and {} are the same file", "{} : {} et {} sont le même fichier", "{}: {} y {} son el mismo archivo", "{}: {} und {} sind dieselbe Datei"],
    ["{}: {} is a folder (cp -r copies it and all it holds)", "{} : {} est un dossier (cp -r le copie avec tout son contenu)", "{}: {} es una carpeta (cp -r la copia con todo su contenido)", "{}: {} ist ein Ordner (cp -r kopiert ihn mit allem Inhalt)"],
    ["{}: won't move {}", "{} : refuse de déplacer {}", "{}: no moverá {}", "{}: verschiebt {} nicht"],
    ["{}: {} is a folder", "{} : {} est un dossier", "{}: {} es una carpeta", "{}: {} ist ein Ordner"],
    ["{}: can't change {}", "{} : impossible de modifier {}", "{}: no se puede cambiar {}", "{}: {} lässt sich nicht ändern"],
    ["{}: disk full", "{} : disque plein", "{}: disco lleno", "{}: Laufwerk voll"],
    ["{}: too many files", "{} : trop de fichiers", "{}: demasiados archivos", "{}: zu viele Dateien"],
    ["{}: can't move a folder into itself", "{} : impossible de déplacer un dossier dans lui-même", "{}: no se puede mover una carpeta dentro de sí misma", "{}: ein Ordner lässt sich nicht in sich selbst verschieben"],
    ["{}: disk error", "{} : erreur de disque", "{}: error de disco", "{}: Laufwerksfehler"],
    ["{}: {} was changed meanwhile: it is still there", "{} : {} a été modifié entre-temps : il est toujours là", "{}: {} cambió mientras tanto: sigue ahí", "{}: {} wurde inzwischen geändert: es ist noch da"],
    ["move", "déplacer", "mover", "verschieben"],
    ["copy", "copier", "copiar", "kopieren"],
    ["not enough memory", "pas assez de mémoire", "no hay memoria suficiente", "nicht genug Speicher"],
    ["disk error", "erreur de disque", "error de disco", "Laufwerksfehler"],
    ["{}: {}", "{} : {}", "{}: {}", "{}: {}"],
    ["{}: {}: {}", "{} : {} : {}", "{}: {}: {}", "{}: {}: {}"],
    ["not a folder", "pas un dossier", "no es una carpeta", "kein Ordner"],
    ["already exists", "existe déjà", "ya existe", "gibt es schon"],
    ["bad name", "nom incorrect", "nombre incorrecto", "ungültiger Name"],
    ["path too long", "chemin trop long", "ruta demasiado larga", "Pfad zu lang"],
    ["folder not empty", "dossier non vide", "la carpeta no está vacía", "Ordner nicht leer"],
    ["usage: cat <file>", "usage : cat <fichier>", "uso: cat <archivo>", "Aufruf: cat <Datei>"],
    ["usage: stop <task|service>", "usage : stop <tâche|service>", "uso: stop <tarea|servicio>", "Aufruf: stop <Aufgabe|Dienst>"],
    ["usage: start <service>", "usage : start <service>", "uso: start <servicio>", "Aufruf: start <Dienst>"],
    ["usage: write <file> <text>", "usage : write <fichier> <texte>", "uso: write <archivo> <texto>", "Aufruf: write <Datei> <Text>"],
    ["usage: add <file> <text>", "usage : add <fichier> <texte>", "uso: add <archivo> <texto>", "Aufruf: add <Datei> <Text>"],
    ["usage: touch <file>", "usage : touch <fichier>", "uso: touch <archivo>", "Aufruf: touch <Datei>"],
    ["usage: firewall [on | off | allow <port> | close <port>]", "usage : firewall [on | off | allow <port> | close <port>]", "uso: firewall [on | off | allow <puerto> | close <puerto>]", "Aufruf: firewall [on | off | allow <Port> | close <Port>]"],
    ["firewall: on", "pare-feu : en marche", "cortafuegos: activo", "Firewall: an"],
    ["firewall: off: others can reach every program that listens", "pare-feu : arrêté : tout programme à l’écoute est joignable", "cortafuegos: inactivo: se llega a todo programa que escucha", "Firewall: aus: jedes lauschende Programm ist erreichbar"],
    ["open:     port {}, to any program", "ouvert :  port {}, à tout programme", "abierto:  puerto {}, a cualquier programa", "offen:    Port {}, für jedes Programm"],
    ["open:     port {}, to {}", "ouvert :  port {}, à {}", "abierto:  puerto {}, a {}", "offen:    Port {}, für {}"],
    ["closed:   port {}, where {} listens", "fermé :   port {}, où {} écoute", "cerrado:  puerto {}, donde escucha {}", "zu:       Port {}, wo {} lauscht"],
    ["port {} was not open", "le port {} n’était pas ouvert", "el puerto {} no estaba abierto", "Port {} war nicht offen"],
    ["usage: volume [0-100]", "usage : volume [0-100]", "uso: volume [0-100]", "Aufruf: volume [0-100]"],
    ["usage: net", "usage : net", "uso: net", "Aufruf: net"],
    ["usage: wifi [on|off|leave], wifi join|hidden <name> [password], wifi forget <name>", "usage : wifi [on|off|leave], wifi join|hidden <nom> [mot de passe], wifi forget <nom>", "uso: wifi [on|off|leave], wifi join|hidden <nombre> [contraseña], wifi forget <nombre>", "Aufruf: wifi [on|off|leave], wifi join|hidden <Name> [Passwort], wifi forget <Name>"],
    ["wifi: {}", "wifi : {}", "wifi: {}", "wifi: {}"],
    ["wifi: not known: {}", "wifi : inconnu : {}", "wifi: no conocida: {}", "wifi: nicht bekannt: {}"],
    ["a name has 1 to 32 bytes", "un nom a de 1 à 32 octets", "un nombre tiene de 1 a 32 bytes", "ein Name hat 1 bis 32 Bytes"],
    ["forgotten: {}", "oublié : {}", "olvidada: {}", "vergessen: {}"],
    ["arcane 0.1 - jinxed micro-kernel, jyu terminal, jsh shell, jfs disk\n", "arcane 0.1 - micro-noyau jinxed, terminal jyu, shell jsh, disque jfs\n", "arcane 0.1 - micronúcleo jinxed, terminal jyu, shell jsh, disco jfs\n", "arcane 0.1 - Mikrokern jinxed, Terminal jyu, Shell jsh, Laufwerk jfs\n"],
    ["files are kept in memory only\n", "les fichiers restent en mémoire seulement\n", "los archivos solo se guardan en memoria\n", "Dateien bleiben nur im Speicher\n"],
    ["disk: {} KiB, {} KiB used, {} file{|s}, {} folder{|s}", "disque : {} Kio, {} Kio utilisé{|s}, {} fichier{|s}, {} dossier{|s}", "disco: {} KiB, {} KiB usado{|s}, {} archivo{|s}, {} carpeta{|s}", "Laufwerk: {} KiB, {} KiB belegt, {} Datei{|en}, {} Ordner"],
    ["(empty)\n", "(vide)\n", "(vacía)\n", "(leer)\n"],
    ["{}: what is {}?", "{} : que veut dire {} ?", "{}: ¿qué es {}?", "{}: was ist {}?"],
    ["usage: {} <text> [file...]", "usage : {} <texte> [fichier...]", "uso: {} <texto> [archivo...]", "Aufruf: {} <Text> [Datei...]"],
    ["usage: {} [file...] (or after |)", "usage : {} [fichier...] (ou après |)", "uso: {} [archivo...] (o después de |)", "Aufruf: {} [Datei...] (oder nach |)"],
    ["{}: more than {} KiB or {} lines", "{} : plus de {} Kio ou {} lignes", "{}: más de {} KiB o {} líneas", "{}: mehr als {} KiB oder {} Zeilen"],
    ["total", "total", "total", "gesamt"],
    ["arcane login: {}\npassword: ", "connexion à arcane : {}\nmot de passe : ", "entrada en arcane: {}\ncontraseña: ", "arcane-Anmeldung: {}\nPasswort: "],
    ["arcane login: the account file is damaged - no one can log in\n", "connexion à arcane : le fichier du compte est abîmé - personne ne peut se connecter\n", "entrada en arcane: el archivo de la cuenta está dañado: nadie puede entrar\n", "arcane-Anmeldung: die Kontodatei ist beschädigt - niemand kann sich anmelden\n"],
    ["\nwrong password - try again\npassword: ", "\nmot de passe incorrect - réessayez\nmot de passe : ", "\ncontraseña incorrecta: inténtelo de nuevo\ncontraseña: ", "\nfalsches Passwort - noch einmal\nPasswort: "],
    ["volume: {}%{}", "volume : {} %{}", "volumen: {} %{}", "Lautstärke: {} %{}"],
    [" (no sound card)", " (pas de carte son)", " (sin tarjeta de sonido)", " (keine Soundkarte)"],
    ["stop: no task {}", "stop : pas de tâche {}", "stop: no existe la tarea {}", "stop: keine Aufgabe {}"],
    ["stop: jsh can't be stopped", "stop : jsh ne peut pas être arrêté", "stop: jsh no se puede detener", "stop: jsh lässt sich nicht stoppen"],
    ["{}: not enough memory", "{} : pas assez de mémoire", "{}: no hay memoria suficiente", "{}: nicht genug Speicher"],
    ["{}: too many programs running", "{} : trop de programmes en marche", "{}: demasiados programas en marcha", "{}: zu viele Programme laufen"],
    ["run: more than {} KiB shown; the rest was left out", "run : plus de {} Kio affichés ; le reste a été laissé de côté", "run: más de {} KiB mostrados; el resto se omitió", "run: mehr als {} KiB angezeigt; der Rest wurde weggelassen"],
    ["program exited with code {}", "le programme s’est terminé avec le code {}", "el programa terminó con el código {}", "das Programm endete mit Code {}"],
    ["program crashed: page fault at {} (address {})", "le programme a planté : défaut de page à {} (adresse {})", "el programa falló: fallo de página en {} (dirección {})", "Programm abgestürzt: Seitenfehler bei {} (Adresse {})"],
    ["program crashed: {} at {}", "le programme a planté : {} à {}", "el programa falló: {} en {}", "Programm abgestürzt: {} bei {}"],
    ["program stopped", "programme arrêté", "programa detenido", "Programm gestoppt"],
    ["program killed by signal {}", "programme tué par le signal {}", "programa terminado por la señal {}", "Programm durch Signal {} beendet"],
    ["network: no card (jinxed knows Intel's e1000, e1000e and igb, Realtek's rtl8169 and rtl8168, virtio-net, and phones and adapters on USB)", "réseau : pas de carte (jinxed connaît e1000, e1000e et igb d’Intel, rtl8169 et rtl8168 de Realtek, virtio-net, et les téléphones et adaptateurs USB)", "red: sin tarjeta (jinxed conoce e1000, e1000e e igb de Intel, rtl8169 y rtl8168 de Realtek, virtio-net, y teléfonos y adaptadores USB)", "Netzwerk: keine Karte (jinxed kennt e1000, e1000e und igb von Intel, rtl8169 und rtl8168 von Realtek, virtio-net sowie Telefone und Adapter an USB)"],
    ["network: {}\naddress: {}\nmask:    {}\ngateway: {}\ndns:     {}", "réseau :     {}\nadresse :    {}\nmasque :     {}\npasserelle : {}\ndns :        {}", "red:               {}\ndirección:         {}\nmáscara:           {}\npuerta de enlace:  {}\ndns:               {}", "Netzwerk: {}\nAdresse:  {}\nMaske:    {}\nGateway:  {}\nDNS:      {}"],
    ["network: {}, waiting for an address (DHCP)", "réseau : {}, en attente d’une adresse (DHCP)", "red: {}, esperando una dirección (DHCP)", "Netzwerk: {}, wartet auf eine Adresse (DHCP)"],
    ["no file in {}", "pas de fichier dans {}", "no hay archivo en {}", "keine Datei in {}"],
    ["its file is longer than {} bytes", "son fichier dépasse {} octets", "su archivo supera {} bytes", "seine Datei ist länger als {} Bytes"],
    ["bad file: {}", "fichier incorrect : {}", "archivo incorrecto: {}", "fehlerhafte Datei: {}"],
    ["its file is not text", "son fichier n’est pas du texte", "su archivo no es texto", "seine Datei ist kein Text"],
    ["run: not a program", "run : pas un programme", "run: no es un programa", "run: kein Programm"],
    ["run: program not found", "run : programme introuvable", "run: no se encuentra el programa", "run: Programm nicht gefunden"],
    ["run: arguments too long", "run : arguments trop longs", "run: argumentos demasiado largos", "run: Argumente zu lang"],
    ["settings: they need the desktop", "settings : il faut le bureau", "settings: hace falta el escritorio", "settings: nur mit dem Desktop"],
    ["too many programs running", "trop de programmes en marche", "demasiados programas en marcha", "zu viele Programme laufen"],
    ["too many services", "trop de services", "demasiados servicios", "zu viele Dienste"],
    ["no run line", "pas de ligne run", "falta la línea run", "keine run-Zeile"],
    ["line {}: not run, start at boot or restart on crash", "ligne {} : ni run, ni start at boot, ni restart on crash", "línea {}: no es run, start at boot ni restart on crash", "Zeile {}: weder run noch start at boot noch restart on crash"],
    ["line {}: a second run line", "ligne {} : une deuxième ligne run", "línea {}: una segunda línea run", "Zeile {}: eine zweite run-Zeile"],
    ["line {}: too long", "ligne {} : trop longue", "línea {}: demasiado larga", "Zeile {}: zu lang"],
    ["hajime: {} is not a folder: no logs", "hajime : {} n’est pas un dossier : pas de journaux", "hajime: {} no es una carpeta: sin registros", "hajime: {} ist kein Ordner: keine Protokolle"],
    ["hajime: can't make {}: no logs", "hajime : impossible de créer {} : pas de journaux", "hajime: no se puede crear {}: sin registros", "hajime: {} lässt sich nicht anlegen: keine Protokolle"],
    ["hajime: safe mode: no service started at boot", "hajime : mode sans échec : aucun service lancé au démarrage", "hajime: modo seguro: ningún servicio iniciado al arrancar", "hajime: abgesicherter Modus: kein Dienst beim Start gestartet"],
    ["hajime: {} started at boot (task {})", "hajime : {} lancé au démarrage (tâche {})", "hajime: {} iniciado al arrancar (tarea {})", "hajime: {} beim Start gestartet (Aufgabe {})"],
    ["hajime: can't start {}: {}", "hajime : impossible de lancer {} : {}", "hajime: no se puede iniciar {}: {}", "hajime: {} startet nicht: {}"],
    ["hajime: no service started at boot", "hajime : aucun service lancé au démarrage", "hajime: ningún servicio iniciado al arrancar", "hajime: kein Dienst beim Start gestartet"],
    ["start: {} is already running (task {})", "start : {} est déjà en marche (tâche {})", "start: {} ya está en marcha (tarea {})", "start: {} läuft schon (Aufgabe {})"],
    ["{} started (task {})", "{} lancé (tâche {})", "{} iniciado (tarea {})", "{} gestartet (Aufgabe {})"],
    ["{} stopped", "{} arrêté", "{} detenido", "{} gestoppt"],
    ["stop: {} is not running", "stop : {} n’est pas en marche", "stop: {} no está en marcha", "stop: {} läuft nicht"],
    ["no services: add one in {}", "aucun service : ajoutez-en un dans {}", "no hay servicios: añada uno en {}", "keine Dienste: legen Sie einen in {} an"],
    ["service          state", "service          état", "servicio         estado", "Dienst           Zustand"],
    ["running (task {})", "en marche (tâche {})", "en marcha (tarea {})", "läuft (Aufgabe {})"],
    ["failed (see {}/{}.txt)", "échec (voir {}/{}.txt)", "fallido (vea {}/{}.txt)", "fehlgeschlagen (siehe {}/{}.txt)"],
    [", at boot", ", au démarrage", ", al arrancar", ", beim Start"],
    ["exited with code {}", "terminé avec le code {}", "terminó con el código {}", "beendet mit Code {}"],
    ["crashed: page fault at {} (address {})", "planté : défaut de page à {} (adresse {})", "falló: fallo de página en {} (dirección {})", "abgestürzt: Seitenfehler bei {} (Adresse {})"],
    ["crashed: {} at {}", "planté : {} à {}", "falló: {} en {}", "abgestürzt: {} bei {}"],
    ["ran out of memory", "à court de mémoire", "se quedó sin memoria", "Speicher ausgegangen"],
    ["killed by signal {}", "tué par le signal {}", "terminado por la señal {}", "durch Signal {} beendet"],
    ["[{}] {} stopped", "[{}] {} arrêté", "[{}] {} detenido", "[{}] {} gestoppt"],
    ["started as task {}", "lancé, tâche {}", "iniciado, tarea {}", "gestartet, Aufgabe {}"],
    ["can't start: {}", "impossible à lancer : {}", "no se puede iniciar: {}", "startet nicht: {}"],
    ["can't restart: {}", "impossible à relancer : {}", "no se puede reiniciar: {}", "startet nicht neu: {}"],
    ["restarting in {} s", "redémarrage dans {} s", "se reinicia en {} s", "Neustart in {} s"],
    ["crashed {} times in a row: not restarted", "planté {} fois de suite : pas relancé", "falló {} veces seguidas: no se reinicia", "{}-mal nacheinander abgestürzt: kein Neustart"],
    ["not a Linux program", "pas un programme Linux", "no es un programa de Linux", "kein Linux-Programm"],
    ["this Linux program is not for x86_64 or i386", "ce programme Linux n’est pas pour x86_64 ou i386", "este programa de Linux no es para x86_64 ni i386", "dieses Linux-Programm ist nicht für x86_64 oder i386"],
    ["this program wants a fixed address (build it with -static-pie)", "ce programme exige une adresse fixe (compilez-le avec -static-pie)", "este programa exige una dirección fija (compílelo con -static-pie)", "dieses Programm verlangt eine feste Adresse (mit -static-pie bauen)"],
    ["the loader this program needs is not on arcane", "le chargeur dont ce programme a besoin n’est pas sur arcane", "el cargador que necesita este programa no está en arcane", "der Lader für dieses Programm ist nicht auf arcane"],
    ["this Linux program is damaged", "ce programme Linux est abîmé", "este programa de Linux está dañado", "dieses Linux-Programm ist beschädigt"],
    ["task", "tâche", "tarea", "Aufgabe"],
    ["state   ", "état      ", "estado    ", "Zustand   "],
    ["program", "programme", "programa", "Programm"],
    ["ready", "prêt", "listo", "bereit"],
    ["sleeping", "endormi", "dormido", "schläft"],
    ["waiting", "en attente", "en espera", "wartet"],
    ["blocked", "bloqué", "bloqueado", "blockiert"],
    ["jump to memory that is not code", "saut dans une mémoire qui n’est pas du code", "salto a memoria que no es código", "Sprung in Speicher, der kein Code ist"],
    ["page fault", "défaut de page", "fallo de página", "Seitenfehler"],
    ["debug", "exception de débogage", "excepción de depuración", "Debug-Ausnahme"],
    ["non-maskable interrupt", "interruption non masquable", "interrupción no enmascarable", "nicht maskierbarer Interrupt"],
    ["bound range exceeded", "indice hors limites", "índice fuera de límites", "Index außerhalb der Grenzen"],
    ["device not available", "unité de calcul indisponible", "unidad de cálculo no disponible", "Recheneinheit nicht verfügbar"],
    ["double fault", "double faute", "doble fallo", "doppelter Fehler"],
    ["coprocessor segment overrun", "dépassement de segment du coprocesseur", "desbordamiento de segmento del coprocesador", "Segmentüberlauf des Koprozessors"],
    ["invalid TSS", "TSS invalide", "TSS no válido", "ungültiges TSS"],
    ["segment not present", "segment absent", "segmento ausente", "Segment nicht vorhanden"],
    ["machine check", "erreur matérielle du processeur", "error de hardware del procesador", "Hardwarefehler des Prozessors"],
    ["virtualization error", "erreur de virtualisation", "error de virtualización", "Virtualisierungsfehler"],
    ["control protection error", "violation du flot de contrôle", "violación del flujo de control", "Verletzung des Kontrollflusses"],
    ["hypervisor injection", "injection par l’hyperviseur", "inyección del hipervisor", "Eingriff des Hypervisors"],
    ["VMM communication", "communication avec l’hyperviseur", "comunicación con el hipervisor", "Kommunikation mit dem Hypervisor"],
    ["security exception", "exception de sécurité", "excepción de seguridad", "Sicherheitsausnahme"],
    ["reserved", "exception réservée", "excepción reservada", "reservierte Ausnahme"],
    ["bad signal frame", "retour de signal incorrect", "retorno de señal incorrecto", "fehlerhafte Rückkehr aus einem Signal"],
    ["syscall from 32-bit code", "syscall depuis du code 32 bits", "syscall desde código de 32 bits", "syscall aus 32-Bit-Code"],
    ["int 0x80 from a 64-bit program", "int 0x80 depuis un programme 64 bits", "int 0x80 desde un programa de 64 bits", "int 0x80 aus einem 64-Bit-Programm"],
    ["i386 system call from an arcane program", "appel système i386 depuis un programme arcane", "llamada al sistema i386 desde un programa de arcane", "i386-Systemaufruf aus einem arcane-Programm"],
    ["Linux system call from an arcane program", "appel système Linux depuis un programme arcane", "llamada al sistema de Linux desde un programa de arcane", "Linux-Systemaufruf aus einem arcane-Programm"],
    ["arcane system call from a Linux program", "appel système arcane depuis un programme Linux", "llamada al sistema de arcane desde un programa de Linux", "arcane-Systemaufruf aus einem Linux-Programm"],
    ["divide error", "division impossible", "error de división", "Divisionsfehler"],
    ["breakpoint", "point d’arrêt", "punto de interrupción", "Haltepunkt"],
    ["overflow", "dépassement", "desbordamiento", "Überlauf"],
    ["invalid opcode", "instruction invalide", "instrucción no válida", "ungültiger Befehl"],
    ["general protection fault", "violation de protection", "fallo de protección general", "Schutzverletzung"],
    ["stack-segment fault", "défaut de pile", "fallo de pila", "Stapelfehler"],
    ["alignment check", "défaut d’alignement", "error de alineación", "Ausrichtungsfehler"],
    ["x87 floating-point error", "erreur de calcul x87", "error de coma flotante x87", "x87-Gleitkommafehler"],
    ["SIMD floating-point error", "erreur de calcul SIMD", "error de coma flotante SIMD", "SIMD-Gleitkommafehler"],
    ["screenshot: {}", "capture d’écran : {}", "captura de pantalla: {}", "Bildschirmfoto: {}"],
    ["screenshot: not saved: {}", "capture d’écran : non enregistrée : {}", "captura de pantalla: no guardada: {}", "Bildschirmfoto: nicht gespeichert: {}"],
    ["the disk said no", "le disque a refusé", "el disco se negó", "das Laufwerk hat abgelehnt"],
    ["os", "système", "sistema", "System"],
    ["shell", "shell", "shell", "Shell"],
    ["terminal", "terminal", "terminal", "Terminal"],
    ["init", "init", "init", "Init"],
    ["de", "bureau", "escritorio", "Desktop"],
    ["font", "police", "letra", "Schrift"],
    ["theme", "thème", "tema", "Thema"],
    ["text {}", "texte {}", "texto {}", "Text {}"],
    ["arcane desktop", "bureau arcane", "escritorio arcane", "arcane-Desktop"],
    ["dark / red", "sombre / rouge", "oscuro / rojo", "dunkel / rot"],
    ["dark / {}", "sombre / {}", "oscuro / {}", "dunkel / {}"],
    ["unknown", "inconnu", "desconocido", "unbekannt"],
    [" in RAM", " en mémoire vive", " en RAM", " im RAM"],
    ["battery: none\n", "batterie : aucune\n", "batería: ninguna\n", "Akku: keiner\n"],
    ["usage: battery", "usage : battery", "uso: battery", "Aufruf: battery"],
    ["usage: report", "usage : report", "uso: report", "Aufruf: report"],
    ["report: no USB stick with a FAT file system: plug one in", "report : aucune clé USB en FAT : branchez-en une", "report: ninguna memoria USB con FAT: conecte una", "report: kein USB-Stick mit FAT: bitte einen einstecken"],
    ["report: the USB stick cannot be written, or is full", "report : la clé USB est pleine ou ne s’écrit pas", "report: la memoria USB está llena o no se puede escribir", "report: der USB-Stick ist voll oder nicht beschreibbar"],
    ["report: not enough memory", "report : pas assez de mémoire", "report: no hay memoria suficiente", "report: nicht genug Speicher"],
    ["written: {} - you may now take the stick out", "écrit : {} - vous pouvez retirer la clé", "escrito: {} - ya puede retirar la memoria", "geschrieben: {} - der Stick kann jetzt heraus"],
    ["report: it goes on the USB stick arcane started from, or the first one you plug in", "report : il va sur la clé USB de démarrage d’arcane, ou la première branchée", "report: va a la memoria USB de la que arrancó arcane, o a la primera que conecte", "report: er kommt auf den USB-Stick, von dem arcane startete, oder den ersten eingesteckten"],
    ["usage: suspend", "usage : suspend", "uso: suspend", "Aufruf: suspend"],
    ["suspend: {}", "suspend : {}", "suspend: {}", "suspend: {}"],
    ["awake again after {} s", "réveillé après {} s", "despierto tras {} s", "nach {} s wieder wach"],
    ["usage: notify [-u] <title> [text]", "usage : notify [-u] <titre> [texte]", "uso: notify [-u] <título> [texto]", "Aufruf: notify [-u] <Titel> [Text]"],
    ["this program wants a fixed address arcane does not have (build it with -static-pie)", "ce programme veut une adresse fixe qu’arcane n’a pas (compilez-le avec -static-pie)", "este programa quiere una dirección fija que arcane no tiene (compílelo con -static-pie)", "dieses Programm will eine feste Adresse, die arcane nicht hat (mit -static-pie bauen)"],
    ["network: {}, no cable", "réseau : {}, pas de câble", "red: {}, sin cable", "Netzwerk: {}, kein Kabel"],
    ["network: no card (jinxed knows most of Intel's and Realtek's, virtio-net, vmxnet3, pcnet, tulip, NE2000 on PCI, and phones and adapters on USB)", "réseau : pas de carte (jinxed connaît la plupart de celles d’Intel et de Realtek, virtio-net, vmxnet3, pcnet, tulip, NE2000 en PCI, et les téléphones et adaptateurs USB)", "red: sin tarjeta (jinxed conoce la mayoría de las de Intel y Realtek, virtio-net, vmxnet3, pcnet, tulip, NE2000 en PCI, y teléfonos y adaptadores USB)", "Netzwerk: keine Karte (jinxed kennt die meisten von Intel und Realtek, virtio-net, vmxnet3, pcnet, tulip, NE2000 auf PCI sowie Telefone und Adapter an USB)"],
    ["  health:       {}", "  santé :       {}", "  salud:        {}", "  Zustand:      {}"],
    ["  temperature:  {} °C", "  température : {} °C", "  temperatura:  {} °C", "  Temperatur:   {} °C"],
    ["  on for:       {} hours", "  allumé :      {} heures", "  encendido:    {} horas", "  in Betrieb:   {} Stunden"],
    ["  life left:    {}%", "  vie restante : {} %", "  vida:         {} %", "  Lebensdauer:  {} %"],
    ["  bad sectors:  {}", "  secteurs abîmés : {}", "  sectores malos: {}", "  defekte Sektoren: {}"],
    ["  written:      {} MiB", "  écrit :       {} Mio", "  escrito:      {} MiB", "  geschrieben:  {} MiB"],
    ["  says nothing of its health", "  ne dit rien de sa santé", "  no dice nada de su salud", "  sagt nichts über seinen Zustand"],
    [" in blocks of {}", " en blocs de {}", " en bloques de {}", " in Blöcken von {}"],
    ["smart: no disk", "smart : pas de disque", "smart: sin disco", "smart: kein Laufwerk"],
    ["battery: ", "batterie : ", "batería: ", "Akku: "],
    ["heat:    ", "chaleur : ", "calor:   ", "Wärme:   "],
    ["mains:   {}", "secteur : {}", "corriente: {}", "Netzstrom: {}"],
    ["lid:     open", "capot :   ouvert", "tapa:    abierta", "Deckel:  offen"],
    ["lid:     closed", "capot :   fermé", "tapa:    cerrada", "Deckel:  geschlossen"],
    ["notify: too many: wait a little", "notify : trop de notifications : attendez un peu", "notify: demasiadas: espere un poco", "notify: zu viele: kurz warten"],
];
