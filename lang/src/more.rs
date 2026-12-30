//! The music player, the monitor and the calculator.

use crate::Row;

pub const ROWS: &[Row] = &[
    ["too many windows are open", "trop de fenêtres sont ouvertes", "hay demasiadas ventanas abiertas", "zu viele Fenster sind offen"],
    ["close one first", "fermez-en d’abord une", "cierre antes una", "schließen Sie zuerst eins"],
    ["music", "musique", "música", "Musik"],
    ["monitor", "moniteur", "monitor", "Monitor"],
    ["calc", "calculatrice", "calculadora", "Rechner"],
    // music
    ["title", "titre", "título", "Titel"],
    ["artist", "artiste", "artista", "Interpret"],
    ["length", "durée", "duración", "Dauer"],
    ["shuffle", "aléatoire", "aleatorio", "Zufall"],
    ["repeat", "répéter", "repetir", "wiederholen"],
    ["repeat one", "répéter un titre", "repetir una", "Titel wiederholen"],
    ["show titles", "afficher les titres", "mostrar títulos", "Titel anzeigen"],
    ["{} title{|s}", "{} titre{|s}", "{} título{|s}", "{} Titel"],
    ["no music in {}", "aucune musique dans {}", "no hay música en {}", "keine Musik in {}"],
    ["no folder {}", "pas de dossier {}", "no hay carpeta {}", "kein Ordner {}"],
    ["nothing is playing", "aucune lecture en cours", "no suena nada", "keine Wiedergabe"],
    ["it is no sound arcane knows", "ce n’est pas un son qu’arcane connaît", "no es un sonido que arcane conozca", "das ist kein Ton, den arcane kennt"],
    ["arcane does not play sounds of this kind yet", "arcane ne lit pas encore les sons de ce type", "arcane aún no reproduce sonidos de este tipo", "arcane spielt Töne dieser Art noch nicht"],
    // monitor
    ["processor", "processeur", "procesador", "Prozessor"],
    ["end the program", "arrêter le programme", "cerrar el programa", "Programm beenden"],
    ["end it", "arrêter", "cerrarlo", "beenden"],
    ["end {}? what it has not saved is lost", "arrêter {} ? ce qui n’est pas enregistré sera perdu", "¿cerrar {}? lo que no haya guardado se pierde", "{} beenden? was nicht gespeichert ist, geht verloren"],
    ["{} has ended", "{} est arrêté", "{} se ha cerrado", "{} ist beendet"],
    ["{} could not be ended", "impossible d’arrêter {}", "no se pudo cerrar {}", "{} lässt sich nicht beenden"],
    ["{} program{|s}", "{} programme{|s}", "{} programa{|s}", "{} Programm{|e}"],
    ["no program of that name", "aucun programme de ce nom", "ningún programa con ese nombre", "kein Programm mit diesem Namen"],
    ["arcane does not tell this window what runs", "arcane ne dit pas à cette fenêtre ce qui tourne", "arcane no le dice a esta ventana qué se ejecuta", "arcane sagt diesem Fenster nicht, was läuft"],
    // find
    ["programs, files, settings, or a sum", "programmes, fichiers, réglages ou un calcul", "programas, archivos, ajustes o una cuenta", "Programme, Dateien, Einstellungen oder eine Rechnung"],
    ["nothing has that name", "rien ne porte ce nom", "nada tiene ese nombre", "nichts heißt so"],
    ["this cannot be opened", "impossible d’ouvrir ceci", "esto no se puede abrir", "das lässt sich nicht öffnen"],
    ["enter copies it", "entrée le copie", "intro lo copia", "Eingabe kopiert es"],
    // calc
    ["deg", "deg", "deg", "deg"],
    ["rad", "rad", "rad", "rad"],
    ["this cannot be read", "ce calcul est illisible", "no se entiende", "das ist nicht lesbar"],
    ["nothing can be divided by 0", "on ne divise pas par 0", "no se puede dividir entre 0", "durch 0 kann man nicht teilen"],
    ["it has no value", "il n’y a pas de valeur", "no tiene valor", "es hat keinen Wert"],
    ["it is too big", "c’est trop grand", "es demasiado grande", "das ist zu groß"],
];
