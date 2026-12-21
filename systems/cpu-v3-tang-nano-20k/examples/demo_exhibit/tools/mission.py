"""Horizons ephemerides and epoch helpers for the Voyager exhibit."""
import csv
from datetime import datetime as DT
from pathlib import Path
import numpy as np
from scipy.interpolate import CubicHermiteSpline

ROOT=Path(__file__).resolve().parent
DATA=ROOT/'data'
AU=149597870.7
BODIES=['earth','jupiter','saturn','uranus','neptune']
def seconds(s):
    return (DT.fromisoformat(s)-DT(1970,1,1)).total_seconds()
def load(name):
    with (DATA/(name+'.csv')).open() as f:
        x=np.array([[seconds(row[0]),*map(float,row[1:])] for row in list(csv.reader(f))[1:]])
    return x[:,0],CubicHermiteSpline(x[:,0],x[:,1:4],x[:,4:])
def unit(a):
    return np.asarray(a)/np.maximum(1e-12,np.linalg.norm(a,axis=-1,keepdims=True))
orbit_time,orbit=load('cruise')
distant_times,distant=load('beyond')
D=seconds
DATES=[D(t) for t in ['1977-08-20T15:32','1979-07-09T22:29:51','1981-08-26T03:24:57',
                       '1986-01-24T17:59:47','1989-08-25T03:56:36','2018-11-05T00:00']]
