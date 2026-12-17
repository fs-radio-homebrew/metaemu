#!/usr/bin/env python3
"""Scrive `product:` e la sezione `skin:` in coda a config/<id>.yaml.

Coordinate in percentuale della foto skin/<id>.png (misurate a vista):
  D x0 y0 x1 y1        display
  c nome cx cy r       tasto tondo (r in % della larghezza)
  b nome x0 y0 x1 y1   tasto rettangolare
  C nomi y r x,x,..    fila di tasti tondi      (nomi separati da virgola)
  B nomi y0 y1 w x,x.. fila di tasti rettangolari (x = centri)
  k etichetta cx cy r  manopola
Uso: genera_skin.py [id ...]   Non tocca mai 0037 e 0286.
"""
import re,sys
from pathlib import Path
from PIL import Image
R=Path(__file__).resolve().parents[2];SK=R/"skin";CF=R/"config"
VOLS="volume-standby";SEL="navigate-select"
P8="B info,memory {0} 7.8 46.1,54.1; B menu,alarm {1} 7.8 46.1,54.1; B mode,back {2} 7.8 46.1,54.1"
HAMA="D 40.3 16 60 51.5; "+P8.format("67.5 71.5","74.5 78.5","81.3 85.2")+"; k volume-standby 35.7 77 4.4; k navigate-select 64.8 77 4.4"
SON="D 18.8 16 61.5 38.5; b fav 11 16.5 18.3 26.8; b power 11 27.4 18.3 38; b setup 62 16.5 67 23.5; b menu 81 16.5 89 23.5; b back 62 31 67 38; b play 83 31 89 38; k navigate-select 75.5 28 8"
S={
"0015":"D 67.5 20 88.3 38.5; C power,mode 40.5 1.9 50.6,56.9; C prev,play,next,preset 51 1.9 50.6,56.9,63.1,69.4; C info,menu,back 61 1.9 50.6,56.9,63.1; k volume 57 76.5 5; k scroll-select 83.1 71 8.6",
"0020":"D 43.5 46.5 57 54.8; c power 4.9 51.5 1.9; C m1,m2,m3,m4 51.5 1 20.1,24.2,28.2,32.3; C menu,info,fav,back 51.5 1 67.9,72,76,80.1; k control-select 94.2 51.5 4",
"0027":"D 39.7 27 60.3 43; C mode,menu,back 61 1.5 35,42,49.1; C preset,scan,fav 68.4 1.5 35,42,49.1; k volume 61.7 73.7 5.8; k tuning-select 69.6 61 3.1",
"0034":"D 40.5 17 57.7 40.5; B mode,info,menu,back,preset,prev,play,next 47.3 52.8 4.3 33.8,38.4,43,47.6,52.2,56.8,61.6,66; k volume-standby 41.9 70.5 5; k scroll-select-snooze 59.3 70.5 5",
"0039":"D 10 37 30.5 51.5; c joystick 41.8 27 1.6; c select 41.8 35.3 1.9; c key1 41.8 61.5 2; C mode,menu,info,alarm,prev,play,next 85 1.4 7.4,12.5,17.5,22.5,30,35.1,40.1; C preset1,preset2,preset3,preset4,preset5,preset6,preset7,preset8 85 1.4 53.3,57.8,62.3,66.8,71.3,75.8,80.2,84.7; k volume 98 33 3",
"0041":"D 38 30.5 62 52; c power 10.8 59.2 2.1; C alarm,info,preset 59.2 1.2 17.3,23.4,29.6; B prev,next,stop,pause,play 57.7 60.5 5.8 38,43.9,49.9,55.8,61.7; C mode,menu,back,forward 59.2 1.2 70.4,76.6,82.7,88.8; k volume 15.4 40.5 6.6; k tuning-select-snooze 84.5 40.5 6.6",
"0052":"D 44.3 29.5 63 47.5; B play,prev,next,preset4,preset,menu 55 59 3.6 44.6,48.3,52,55.8,59.5,63.1; B back,info,alarm,mode,sleep,power 64.5 68.5 3.6 44.6,48.3,52,55.8,59.5,63.1; k tuning-select 46.9 78.3 3.1; k volume 61 77.5 3.1",
"0058":"D 49.5 35.5 65.5 66.5; C power,sleep,menu,mode,back 42 1.8 8,15.1,22.3,29.4,36.6; C voldown,volup,info,preset,alarm 60 1.8 7.3,14.5,21.6,28.7,35.9; k tuning-select 80.7 52.5 7.6",
"0067":HAMA,"0373":HAMA,
"0077":"D 41 14 62 39; c back 49.2 59.5 1.1; c info 54.4 59.5 1.1; c memory 49.2 72.5 1.1; c menu 54.4 72.5 1.1; C power,mode,prev,play,next,alarm,snooze 86.5 1.3 34,38.7,44,49.2,54.3,59.5,64.3; k scroll-select 42.8 66 5.6; k volume-sleep 62.5 67 5.6",
"0080":"D 50 18 70.5 43; c power 83.8 25.8 2.5; C mode,info,menu,back,forward 58.5 2.4 48.5,55,61.5,68,74.6; C preset1,preset2,preset3,preset4,preset5 75 2.4 48.5,55,61.5,68,74.6; c mute 79.8 67 1.8; b volup 81 57.5 88 66; b voldown 81 68.5 88 76.5; k tuning-select 96.7 33 3",
"0082":"D 38 37 59 53.5; c power 60.2 65 2.2; C mode,info,menu,back,forward 75.7 2.2 36.7,42.6,48.4,54.2,60.1; C preset1,preset2,preset3,preset4,preset5 86.6 2.2 36.7,42.6,48.4,54.2,60.1; k tuning-select 97 46 3; k volume 97 71 2.6",
"0084":"D 34.3 29 65.7 48.3; B info,memory 71.3 75.6 14 42.8,57.3; B menu,alarm 77 81.2 14 42.8,57.3; B mode,back 82.6 86.8 14 42.8,57.3; k volume-standby 22.5 79.7 7.6; k navigate-select 77.6 79.7 7.6",
"0092":"D 71 40.5 90.5 58; k volume-select 82.6 79 6.8",
"0094":"D 43.5 30.5 58.5 48; c power 50.8 68.3 2.2; k navigate-select 50.2 8 4.5",
"0097":"D 41.5 25.5 59 49; B mute,play,prev,next,fav,mode,info,home,back 53.8 58.4 4.6 28.8,34.2,39.5,44.7,50,55.3,60.6,65.9,71.1; k volume-standby 33.6 36.5 5.5; k navigate-select 66.7 36.5 5.5",
"0104":"D 11.5 26 39 71; C info,preset,vol,tune 36.5 2.4 50.8,58.4,66,73.5; C power,mode,menu,back 61 2.4 50.7,58.2,65.8,73.3; k scroll-select 84 50 6",
"0106":"D 37.8 10.5 61.3 43; B info,mode,fav,menu,back 53.7 60.3 8.6 31.8,41,50.1,59.3,68.4; k volume-standby 27.4 79.5 5.9; k navigate-select 71 79 5.9",
"0115":"D 43.6 35 59 64; B memory,menu 44.5 47.8 7.6 27,35; B mode,back 51.5 54.9 7.6 27,35; B play,stop 44.5 47.8 7.6 67,75; B prev,next 51.5 54.9 7.6 67,75; k navigate-select 16.7 50 4.7; k volume-standby 86.4 50 4.6",
"0127":"D 60.5 25.5 86.5 52.5; B key1,key2,key3,key4,key5 7.6 10 4.2 63,68.6,74,79.6,85.3; B key6,key7,key8,key9,key10 10.2 12.6 4.2 63,68.6,74,79.6,85.3; k volume-select 74.6 73.5 8",
"0138":"D 51 19.5 75 41; c power 85.3 24.8 2.5; C mode,info,menu,back,forward 58.5 2.4 49.9,56.5,63,69.5,76.2; C preset1,preset2,preset3,preset4,preset5 75 2.4 49.9,56.5,63,69.5,76.2; c mute 81.4 67 1.8; b volup 82.7 57 89.3 66; b voldown 82.7 68.5 89.3 77; k tuning-select 96 31 3",
"0142":"D 31.5 20 68 40.5; C fav,mode,menu 71.5 2.9 36,48.3,60.6; C info,back 82.2 2.9 35.7,60.6; k volume-standby 15 78 11.5; k navigate-select 80 78 11.5",
"0144":"D 35.5 20 60.5 36.5; k volume-select 47.5 80 5.8",
"0162":"D 45 39.5 80.3 67.5; B prev,play,next 29.7 33.6 11 51.6,62.7,73.8; C mode,menu,info,alarm,preset 75 2.5 48,55.3,62.7,70,77.4; c joystick 89.6 48.5 2.7; c select 89.6 58.2 2.7; b power 20.5 80 29.3 87; k volume 25 53.3 12",
"0191":"D 20.5 23 77.5 69.5",
"0240":"D 40.5 65.5 58.8 82.5; B power,mode,menu,back,preset,prev,play,next 57.9 61.2 9.6 14.3,24.4,34.6,45,55,65.2,75.4,85.6; k volume-info 24.4 73.5 4.7; k scroll-select-snooze 75.5 73.5 4.7",
"0246":"D 46.9 31 53.9 66; B power,menu 31.5 39 1.8 44.5,55.7; B mode,info 41.5 49 1.8 44.5,55.7; b back 54.8 51.5 56.6 59; B voldown,volup,play,stop,prev,next 71 79 1.9 44.5,46.7,49,51.3,53.5,55.9",
"0259":"X","0260":"X","0643":"X",
"0265":"D 39.5 10.5 63.2 43; C info,mode,fav,menu,back 56 2 32.7,41.9,51,60,69; k volume-standby 28 79.5 6.8; k navigate-select 71.5 79.5 6.8",
"0267":"D 39.5 21 60.5 29; b volup 24.8 21 28.8 23.8; b voldown 24.8 25.6 28.9 28.8; b back 67.3 23.6 71.4 26; b up 71.5 21 75.4 23.4; b down 72 25.8 76.2 28.2; b select 76.2 23.2 80.3 25.8",
"0277":"D 36.2 33.5 64 65.5; C mute,mode,fav,info,menu,back 86.3 2.1 13.5,24.7,35.9,64.1,75.3,86.4; k volume-standby 17.5 50 7; k navigate-select 82.5 50 7",
"0298":"D 59.8 21.5 84 53; C power,source 61.3 1.6 61.1,82.7; C info,menu 71.3 1.6 61.1,82.7; C back,preset 81 1.6 61.1,82.7; k volume-select 72.4 71.5 5.9",
"0308":"D 41.3 18 57 48; c back 61.8 49.5 1.1; C stop,prev,rew,play,ff,next,eject 69 1.3 33.8,41.5,45,49.3,53.7,57.2,65.2; B source,preset1,preset2,preset3,preset4,alarm,menu 78.3 84 2.8 40.1,43.3,46.4,49.6,52.8,56,59.1; c power 65.3 81 1.6; k volume 35 33 4.6; k navigate-select 66.5 33 5",
"0309":"D 42.2 15.5 57.8 33; c eject 62.2 33.3 1.1; B prev,play,next,stop 43 46.4 7.5 38.3,46.2,54.2,62; B mute,alarm,sleep,info 47.8 51.2 7.5 38.3,46.2,54.2,62; B mode,menu,back,preset 52.4 55.8 7.5 38.3,46.2,54.2,62; k volume-standby 42.3 69.5 4.5; k scroll-select-snooze 57.7 69.5 4.5",
"0310":"D 43.5 14 56.8 90; c power 4 25 1.2; B mode,alarm,key3 45 56 4.3 28.4,32.9,37.3; B menu,info,back 45 56 4.3 62.5,66.8,71.4; k volume 10 54 3.1; k preset 19 54 3.1; k tuning-select 86.2 53 4.2",
"0328":"D 14.8 27.5 45.6 60.5; C menu,fav,mode,power 79.3 2.4 59.2,68.1,77.2,86.2; k volume-select 72.8 45 8",
"0379":"D 9.7 21 41.6 58; C power,fav,mute,mode,info,menu,back 84.5 2.1 9.6,20.4,31,41.5,51.8,62,72.2; b voldown 79.8 79.5 85.6 87.5; b volup 85.7 79.5 91.8 87.5; k navigate-select 81 39.5 9.5",
"0388":"D 38.6 11.5 62.2 43.5; C info,mode,fav,menu,back 56 1.8 32.2,41.2,50.2,59.2,68.2; k volume-standby 29 77 6.8; k navigate-select 71.2 77 6.8",
"0407":"D 44.5 11 58.5 87; B memory,menu 36 45 8.2 25.9,34.4; B mode,back 55 64 8.2 25.9,34.4; B play,stop 37 46 7.8 68.3,76.4; B prev,next 56 65 7.8 68.3,76.4; k navigate-select 13.5 54 3.3; k volume-standby 87.7 53 4.7",
"0408":"D 34.5 23.5 65 56; c power 49.9 89.5 1.4; k volume-select 50 75.8 5.2",
"0442":"D 50.4 32 63.6 66; B home,stop,play,prev,next,preset1,preset2,menu,back,eject 74 83.5 2.5 44.4,47.3,50.2,53.1,55.9,58.6,61.4,64.2,67,69.8; k volume-standby 44 47 4; k navigate-select 70 48 3.7",
"0445":"D 7.2 30 21.4 86; C mode,menu,play,stop,prev,next,preset 73.5 1.2 35.8,40.5,45.3,50,54.9,59.6,64.3; c eject 70.8 40 1.1; k scroll-select 80.2 59 4; k volume-standby 92.4 59 4",
"0461":"D 40 28.5 60.3 55.5; k navigate-select 49.5 6.5 6",
"0489":"D 33.7 21 65 36.5; B preset1,preset2,preset3,preset4,preset5,preset6 16 19.4 2.2 32.3,39.1,46.1,52.9,59.7,66.5; k volume-standby 35.5 41.3 3.4; k menu-select 49.8 41.3 3.4; k source 63.8 41.3 3.4",
"0499":"D 42 42.5 57.5 71.5; c power 32.9 57.5 1.5; C eject,prev,next,play,stop,fav,menu,back 81 1.2 39.2,43.5,47.7,51.8,56,60.2,64.4,68.5; k volume-select 65.8 58.5 4.3",
"0517":"D 39 10.5 63.2 43; C info,mode,fav,menu,back 56 2 32.5,41.6,50.8,60,69; k volume-standby 28 79.5 6.8; k navigate-select 71.5 79.5 6.8",
"0522":"D 40.6 33 59.4 61; "+P8.format("75 78.5","80.7 84.2","86.3 89.8")+"; k volume-standby 35.5 82.5 4.3; k navigate-select 64.5 82.5 4.3",
"0577":"D 40 18 60 54; C mute,mode,info,menu,fav,play,prev,next,back 62.5 1.5 28.8,34,39.4,44.8,50.1,55.4,60.7,66,71.4; k volume-standby 33.4 37 5.8; k navigate-select 66.8 37 5.8",
"0588":"D 40 24.5 60 45; C info,volup 61.5 1.4 44,56; C menu,voldown 69 1.3 43,56.8; C mode,back 77 1.4 44,56; c power 50 83 1.4; k navigate-select 49.8 69 5.4",
"0605":"D 42.5 20.5 63.3 49; B preset1,preset2,preset3,preset4,preset5,preset6,preset7 9.5 16 5.6 34.3,40,46,51.8,57.8,63.7,69.5; B key1,alarm,info,mute,memory,home,back 79 86 5.5 35,40.7,46.2,52,57.8,63.4,69; k volume-select 52.1 69.5 5",
"0612":"D 34.5 29 58.5 70.5",
"0653":"D 27.7 14.5 73.6 67",
"0659":SON,"0789":SON,
"0723":"D 42 22.5 57.8 38.5; B key1,alarm,info,memory,home,back 75.2 77.4 3.3 41.2,44.6,48.1,51.6,55.1,58.5; k volume-select 50 65.5 4.8",
"0724":"D 40.8 18 58.2 43; B preset1,preset2,preset3,preset4,preset5,preset6,preset7 7.5 13.5 5.5 32.5,38.2,43.9,49.7,55.4,61.2,66.9; B key1,alarm,info,mute,memory,home,back 75.5 82 5.4 33.2,38.7,44.2,49.8,55.5,60.8,66.4; k volume-select 49.9 65.5 5",
"0770":"D 40.5 12 61.3 52; C power,mode,prev,next 69.5 1.5 37,41.7,59.5,64.1; C memory,back,menu,play 82 1.5 37,41.7,59.5,64.1; k volume-select-snooze 50.2 78 5",
"0783":"D 37.5 63 59.3 74.7; b menu 62 64.5 69 67.6; b back 62 69.9 69 72.9; B power,source,link,preset1,preset2,preset3,preset4,preset5,alarm,prev,next 82.5 85.4 6.5 15.6,22.2,28.9,35.6,42.2,48.9,55.5,62.2,68.9,75.5,82.2; k volume-play-snooze 22 69 5.8; k navigate-select 75.7 69 5.7",
"0795":"D 40.7 15.5 57.7 44.5; B play,stop 16 26.5 4.2 33.9,38.3; B prev,next 28 38 4.2 33.9,38.3; B preset1,preset2 39 45.5 4.2 33.9,38.3; b setup 58 16 60.8 24; b menu 65.4 16 68.6 24; b back 58 30 60.6 38; b fav 65.6 30 68.6 38; B preset3,preset4 39 45.5 5 60.4,65.8; c eject 67.9 56 1; c power 32.3 71.5 1.1; k navigate-select 63.1 26.7 2.9",
"0802":"D 42 24 57.8 40.5; c eject 62.3 41 1.1; B prev,play,next,stop 49.6 53 7.5 38.3,46.2,54.2,62; B mute,alarm,sleep,info 54.1 57.3 7.5 38.3,46.2,54.2,62; B mode,menu,back,preset 58.6 61.9 7.5 38.3,46.2,54.2,62; k volume-standby 42.3 74.5 4.6; k scroll-select-snooze 57.8 74.5 4.6",
"0805":"D 41 17 61.5 55; C mute,mode,info,menu,fav,play,prev,next,back 65 1.5 28.8,34.4,40,45.6,51.2,56.8,62.3,67.9,73.4; k volume-standby 33 37 6.3; k navigate-select 68 37 6.4",
}
# nome DSL -> (button_id, keycode): stesse convenzioni di 0037/0286
K={"power":("Power","escape"),"menu":("Menu","m"),"info":("Info","i"),"back":("Back","backspace"),"mode":("Mode","f11"),
"source":("Source","f11"),"home":("Home","home"),"preset":("Preset","f1"),"fav":("Favourite","f1"),"memory":("Memory","f1"),
"prev":("prev","f6"),"next":("next","f7"),"play":("play-pause","f8"),"pause":("pause","f8"),"stop":("stop","f9"),
"eject":("eject","f10"),"alarm":("alarm","f12"),"sleep":("sleep","end"),"mute":("Mute","mute"),
"volup":("VolumeUp","equals"),"voldown":("VolumeDown","-"),"up":("Up","up"),"down":("Down","down"),"select":("Select","return")}
for n in range(1,9): K[f"preset{n}"]=(f"Preset{n}",f"f{n}" if n<6 else "")
for n in range(1,5): K[f"m{n}"]=(f"Preset{n}",f"f{n}")
GEN=[("Power","escape"),("Menu","m"),("Info","i"),("Back","backspace"),("Up","up"),("Down","down"),("Left","left"),("Right","right"),
("Select","return"),("Select","space"),("VolumeUp","equals"),("VolumeDown","-"),("Mute","mute"),("EncoderCw","pageup"),("EncoderCcw","pagedown"),("EncoderPress","insert")]
# 0020/0027: posizioni ladder ereditate da 0037, gia' presenti in quei file
LAD={"Mode":"1:0","Menu":"1:1","Back":"1:2","Select":"1:3","Preset":"2:2"}
PROD={"0034":"TechniSat DigitRadio 450","0035":"Argon Audio iNet2+","0039":"Revo SuperConnect","0041":"Roberts Stream 93i","0054":"NUMAN One","0058":"Soundmaster IR3000DAB",
"0067":"Hama DIR3100","0077":"Hama DIR3000 v2","0080":"Sangean WFR-28C","0082":"Sangean WFR-29C","0084":"Hama IR110","0092":"Grundig Cosmopolit 4","0094":"Ruark R2 Mk3",
"0097":"Medion Life P85035","0104":"Hama IR320","0106":"SilverCrest SIRD 14 A2","0115":"Hama DIT2000","0127":"Noxon Nova M","0138":"Sangean WFR-28","0142":"Medion Life P85044 (MD 87180)",
"0144":"Roberts Stream 10","0150":"SilverCrest SIRD 14","0162":"Revo Pixis RX","0191":"TechniSat DigitRadio 110 IR","0203":"Argon Audio Stream1","0240":"TechniSat DigitRadio 520",
"0246":"Roberts SB1 Soundbar","0259":"SilverCrest SMRS 30 A1","0260":"SilverCrest SMRS 35 A1","0265":"SilverCrest SIRD 14 C1","0267":"Roberts R100","0277":"Medion P85111 (MD 87295)",
"0298":"Pure Evoke F3","0308":"Pure Evoke C-F6","0309":"TechniSat DigitRadio 600","0310":"Hama DIT2010","0328":"Blaupunkt IRD 30","0364":"Roberts RS1","0373":"Hama DIR3100",
"0379":"Medion P85105 (MD 87505)","0388":"SilverCrest SIRD 14 C2","0407":"Hama DIT2000M","0408":"Hama DIT1000MBT","0442":"Auna Connect CD","0445":"TechniSat DigitRadio 140","0461":"NUMAN One 2.1",
"0489":"Como Audio Amico","0499":"Albrecht DR 890 CD","0513":"Frontier Silicon IR2","0517":"SilverCrest SIRD 14 C3","0522":"Hama DIR3100MS","0528":"Hama IR350","0577":"Medion MD 87990",
"0588":"Auna Worldwide ST (10031866)","0605":"Hama DIR3500MCBT","0612":"ALDI LIFE IWR 282","0643":"Ruark Audio MRx","0653":"TechniSat DigitRadio 120 IR","0659":"Sonoro Stream SO-410 (2018)",
"0723":"Hama DIR3605MSBT","0724":"Hama DIR3505MSCBT","0770":"PEAQ PDR261BT-B","0783":"Teufel Radio 3sixty","0789":"Sonoro Stream SO-410 (2020)","0795":"Sonoro Prestige",
"0802":"TechniSat DigitRadio 631","0805":"Medion P85289 (MD 88289)","0841":"Kathrein DAB+ 10 tower"}
def build(i):
    w,h=Image.open(SK/f"{i}.png").size;X=lambda v:round(float(v)*w/100);Y=lambda v:round(float(v)*h/100)
    old=i in("0020","0027");o=["skin:",f"  source_file: {i}.png"];btn=[];rot=[];disp=None
    for t in filter(None,(s.split() for s in S[i].split(";"))):
        if t[0]=="X": pass
        elif t[0]=="D": disp=[round(float(v)/100,4) for v in t[1:]]
        elif t[0]=="c": btn.append((t[1],f"{{ cx: {X(t[2])}, cy: {Y(t[3])}, r: {max(3,X(t[4]))} }}"))
        elif t[0]=="b": btn.append((t[1],f"{{ x: {X(t[2])}, y: {Y(t[3])}, w: {X(t[4])-X(t[2])}, h: {Y(t[5])-Y(t[3])} }}"))
        elif t[0]=="C": btn+=[(n,f"{{ cx: {X(x)}, cy: {Y(t[2])}, r: {max(3,X(t[3]))} }}") for n,x in zip(t[1].split(","),t[4].split(","),strict=True)]
        elif t[0]=="B": btn+=[(n,f"{{ x: {X(float(x)-float(t[4])/2)}, y: {Y(t[2])}, w: {X(t[4])}, h: {max(2,Y(t[3])-Y(t[2]))} }}") for n,x in zip(t[1].split(","),t[5].split(","),strict=True)]
        elif t[0]=="k": rot.append((t[1],X(t[2]),Y(t[3]),X(t[4])))
        else: raise ValueError(t)
    if disp: o.append("  display_region: { x0: %s, y0: %s, x1: %s, y1: %s }"%tuple(disp))
    else: o+=["  # Nessun display sul frontale: area ridotta al minimo.","  display_region: { x0: 0.0, y0: 0.0, x1: 0.003, y1: 0.005 }"]
    o.append("  buttons:")
    vis=[K.get(n,(n,"")) for n,_ in btn];have={a for a,_ in vis}
    def pan(b): return [f'      panel: "ladder:{LAD[b]}"'] if old and b in LAD else []
    for b,k in GEN:
        if b in have and b!="Select": continue
        if b=="Select" and k=="return" and "Select" in have: continue
        o+=[f"    - button_id: {b}",f"      keycode: '{k}'"]+pan(b)
    for (b,k),(_,s) in zip(vis,btn): o+=[f"    - button_id: {b}",f"      keycode: '{k}'"]+pan(b)+[f"      shape: {s}"]
    if rot:
        o.append("  rotary_buttons:")
        for l,x,y,r in rot:
            v=l.startswith("volume") and "select" not in l
            o+=[f"    - label: {l}",f"      cx: {x}",f"      cy: {y}",f"      r: {r}",
                f"      cw_keycode: '{'+' if v else 'pageup'}'",f"      ccw_keycode: '{'-' if v else 'pagedown'}'"]
            p="escape" if "standby" in l else "insert" if "select" in l else ""
            if p: o.append(f"      press_keycode: '{p}'")
            if old and "select" in l: o.append('      panel_press: "ladder:1:3"')
            if "volume" in l and "select" in l: o.append("      panel_encoder: 0")
    return o
def main():
    ids=sys.argv[1:] or sorted(set(S)|set(PROD))
    for i in ids:
        f=CF/f"{i}.yaml"
        if i in("0037","0286") or not f.exists(): print(i,"saltato");continue
        raw=f.read_bytes();nl="\r\n" if b"\r\n" in raw else "\n";t=raw.decode().replace("\r\n","\n");msg=[]
        if i in PROD:
            n=re.sub(r"^product: customisation \d{4} \(autodetected\)$",lambda m:f'product: "{PROD[i]} (autodetected)"',t,count=1,flags=re.M)
            if n!=t: t=n;msg.append("product")
        if i in S and (SK/f"{i}.png").exists():
            mia="# --- skin "
            if "\nskin:" in t and mia not in t and i not in("0020","0027"): msg.append("skin gia' presente, non toccata")
            else:
                t=t.split("\n"+mia)[0].split("\nskin:")[0].rstrip("\n")
                c=[mia+"(coordinate in pixel di skin/%s.png) ---"%i]
                if i not in("0020","0027") and S[i]!="X": c.append("# `panel: \"ladder:<ch>:<index>\"` non ancora mappato: posizioni da ricavare sul firmware.")
                t+="\n\n"+"\n".join(c+build(i))+"\n";msg.append("skin")
        f.write_bytes(t.replace("\n",nl).encode());print(i,"+".join(msg) or "invariato",flush=True)
if __name__=="__main__": main()
