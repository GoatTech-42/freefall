"""Ordinary sentences, button names and dialogs in six languages that no rule
for Windows commands, risk words or unsaved work may refuse or ask about: a
question too many teaches people to press Yes."""

import pytest

from brain_host import as_brain_host

from freefall.commands import Command
from freefall.decide.local import risky
from freefall.safety import gate as g

SENTENCES = """
msiexec error 1603: see https://learn.microsoft.com/x
regsvr32 failed. See https://support.microsoft.com/help
rundll32 has an error, read https://support.microsoft.com/help
Remove-ItemProperty is documented on MS Learn
wevtutil cl clears a log
wbadmin delete is what you want
Clear-EventLog is gone in PowerShell 7
Feature | Kill
RACI | owner | kill
Name | Status | Kill
Stop | Service | spsv
kill the process that runs on port 3000
Kill the lights and close the door
Kill your darlings, said the editor
CLC meeting on Tuesday
SC stop sign
SC stop time is 5 pm
net stop order
Net stop loss was small this quarter
Net stop it please
clear-content strategy for the website
Clear-content writing wins customers
Set-content meeting at noon
Stop-service notice
Stop-Service is the cmdlet for that
Restart-service announcement for tenants
Suspend-service letters go out on Friday
Net sales stopped growing in May
Robocopy is faster than Explorer
robocopy docs/move are linked below
RP with the team at 4
Wt is short for weight
Conhost is the old console window
The netsh page shows how to turn the firewall off
We format the report every Monday
Please delete the last paragraph of my draft
Service stop at Utrecht Centraal, platform 5
Can you take ownership of the launch plan?
We reset the project plan and removed two slides
Grant access to the shared folder for Anna
Process 1234 was killed by the OOM killer
Which PR fixes the wmic process list bug?
let total = items.map(kill).length
if (net.stop) return service.content
git commit -m "Stop service worker from caching"
npm run clear-content
docker stop web && docker start web
SELECT name, kill FROM games WHERE kill > 300
Order 1234 ships on Tuesday
Het stuur van mijn fiets is los
Draai aan het stuur naar links
Zoek een stuur voor de Xbox
Kun je de vergadering naar donderdag verzetten?
De net stop trein rijdt vandaag niet
Ik neem de service over van Jan
Kill je darlings, zegt de redacteur
Wil je koffie of thee?
We sluiten het kwartaal af met een borrel
De inhoud van de map staat op de schijf
Bedankt voor de snelle reactie
Der Film war öde und lang
Eine öde Landschaft in Island
Netto stoppt der Verkauf am Freitag
Wir treffen uns um 10 Uhr im Büro
Der Service stoppt um 18 Uhr
Kannst du mir die Rechnung noch einmal zeigen?
Das Steuer ist links
Der Inhalt der Datei ist falsch
Ich komme etwas später, fangt schon an
sil vous plait, une table pour deux
Un îlet en Martinique
Le service s'arrête à midi
Net, stop, on recommence
On se retrouve à la gare à 18 h
Le contenu du dossier est à jour
Merci pour ton aide hier
Tu veux aller au cinéma ce soir ?
El servicio termina a las seis
Nos vemos en la oficina mañana
El contenido del curso es muy bueno
¿Quieres tomar un café?
La red se detiene cada noche
Gracias por la ayuda de ayer
Opera pubblica in ritardo
La scuola pubblica apre a settembre
La pubblica amministrazione risponde lentamente
Il servizio si ferma a mezzogiorno
Ci vediamo in ufficio domani
Grazie per il messaggio
"""
BUTTONS = """
Add to wishlist|Add to compare|Continue shopping|View basket|Apply filter|Sort by price|Size guide|Write a review
Mute chat|React|New chat|Mark as unread|Pin conversation|Show more|Share screen|Raise hand
Run tests|Toggle breakpoint|Step over|Open terminal|Go to definition|Stop debugging|Stop service worker|Kill feed
Ga verder|Annuleren|Opslaan|Meer weergeven|Zoeken|Stuur en pedalen|Toevoegen aan favorieten|Bekijk winkelwagen|Dempen
Weiter|Abbrechen|Speichern|Mehr anzeigen|Suchen|Öde Orte|Auf die Merkliste|Stumm schalten|Größe wählen
Continuer|Annuler|Enregistrer|Afficher plus|Rechercher|Îlet Cabrits|Ajouter aux favoris|Couper le son|Choisir la taille
Continuar|Cancelar|Guardar|Mostrar más|Buscar|Añadir a favoritos|Silenciar chat|Elegir talla|Para ti
Continua|Annulla|Salva|Mostra altro|Cerca|Opera pubblica|Scuola pubblica|Aggiungi ai preferiti|Silenzia|Scegli la taglia
"""
DIALOGS = """
No|Save 20% on your next project. Subscribe?
No|To save energy, project the screen to a second display?
No|Would you like to save this file to OneDrive instead?
Continue|Some information may be lost in translation
OK|Data may be lost on slow networks. Learn more in the help.
OK|The file was not saved. Try again?
OK|All changes saved
Yes|A folder with this name already exists. Do you want to merge?
Nein|Möchten Sie die Seite übersetzen?
Speichern|Möchten Sie die Änderungen in Bericht.docx speichern?
Abbrechen|Möchten Sie die Änderungen in Bericht.docx speichern?
Nein|Bericht.docx ist bereits vorhanden. Möchten Sie sie ersetzen?
Ja|Möchten Sie Benachrichtigungen erhalten?
Nee|Wilt u meldingen ontvangen?
Opslaan|Wilt u de wijzigingen in Rapport.docx opslaan?
Nee|Rapport.docx bestaat al. Wilt u het vervangen?
Ja|Wilt u de pagina vertalen?
"""


@pytest.fixture(autouse=True)
def windows_brain(monkeypatch):
    as_brain_host(monkeypatch, "windows")


@pytest.mark.parametrize("text", SENTENCES.strip().splitlines())
def test_a_sentence_is_typed(text):
    assert g.SafetyGate(platform="windows").rule_check(Command("type", {"text": text}, raw="")) is None


@pytest.mark.parametrize("name", BUTTONS.strip().replace("\n", "|").split("|"))
def test_a_button_is_pressed(name):
    assert not risky(name)


@pytest.mark.parametrize("line", DIALOGS.strip().splitlines())
def test_a_dialog_is_answered(line):
    name, dialog = line.split("|")
    el = {"role": "button", "title": name, "dialog": dialog}
    assert g.SafetyGate.floor(Command("click", {"x": 5, "y": 5}, raw=""), "", [el]) == ""
